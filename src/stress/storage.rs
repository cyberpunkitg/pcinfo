//! Storage test: on every chosen drive a test file is written with a pattern, read back
//! and compared, pass after pass. Unbuffered I/O (FILE_FLAG_NO_BUFFERING) makes every
//! read come from the drive, not from Windows' file cache. The file is opened with
//! FILE_FLAG_DELETE_ON_CLOSE, so it disappears when the test ends, even after a crash.

use super::{NO_CPU, Run, Worker, splitmix};
use std::sync::atomic::Ordering;
use std::time::Instant;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_NONE, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW,
    GetVolumeInformationW, ReadFile, WriteFile,
};
use windows::Win32::System::IO::OVERLAPPED;
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
use windows::core::HSTRING;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct StorageSettings {
    /// Drive roots, like `D:\`.
    pub drives: Vec<String>,
    /// Test file size per drive.
    pub megabytes: u64,
    /// Passes per drive; 0 = until the time limit.
    pub passes: u32,
}

impl Default for StorageSettings {
    fn default() -> Self {
        StorageSettings { drives: Vec::new(), megabytes: 2048, passes: 3 }
    }
}

#[derive(Clone, Debug)]
pub struct Drive {
    pub root: String,
    pub label: String,
    pub free: u64,
    pub total: u64,
    pub removable: bool,
}

/// Fixed and removable drives with a file system.
pub fn drives() -> Vec<Drive> {
    let mut buf = vec![0u16; 512];
    let n = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    let mut out = Vec::new();
    for root in String::from_utf16_lossy(&buf[..n.min(buf.len())]).split('\0').filter(|s| !s.is_empty()) {
        let h = HSTRING::from(root);
        // DRIVE_REMOVABLE = 2, DRIVE_FIXED = 3
        let kind = unsafe { GetDriveTypeW(&h) };
        if kind != 2 && kind != 3 {
            continue;
        }
        let (mut free, mut total) = (0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(&h, Some(&mut free), Some(&mut total), None) }.is_err() {
            continue;
        }
        let mut name = [0u16; 261];
        let _ = unsafe { GetVolumeInformationW(&h, Some(&mut name), None, None, None, None) };
        let end = name.iter().position(|&c| c == 0).unwrap_or(0);
        out.push(Drive { root: root.to_string(), label: String::from_utf16_lossy(&name[..end]), free, total, removable: kind == 2 });
    }
    out
}

const BLOCK: usize = 4 << 20;
/// Free space left on the drive after the test file.
const KEEP_FREE: u64 = 1 << 30;

pub fn part(s: &StorageSettings) -> super::Part {
    let s = s.clone();
    let workers = s.drives.iter().map(|d| Worker::new(format!("Drive {}", d.trim_end_matches('\\')), NO_CPU, usize::MAX)).collect();
    super::Part {
        name: "Storage".into(),
        workers,
        body: Box::new(move |run, r| {
            std::thread::scope(|sc| {
                for (k, root) in s.drives.iter().enumerate() {
                    let s = &s;
                    let line = super::status_line(k);
                    std::thread::Builder::new()
                        .name(format!("stress-disk-{k}"))
                        .spawn_scoped(sc, move || {
                            line();
                            drive(run, r.start + k, root, s)
                        })
                        .expect("spawn storage worker");
                }
            });
            if s.drives.is_empty() {
                run.note("No drive chosen");
            }
        }),
    }
}

/// Page-aligned buffer (unbuffered I/O needs sector alignment).
struct Buf(*mut u8, usize);

impl Buf {
    fn new(len: usize) -> Option<Buf> {
        let p = unsafe { VirtualAlloc(None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        (!p.is_null()).then_some(Buf(p, len))
    }
    fn bytes(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.0, self.1) }
    }
    fn words(&mut self) -> &mut [u64] {
        unsafe { std::slice::from_raw_parts_mut(self.0 as *mut u64, self.1 / 8) }
    }
}

impl Drop for Buf {
    fn drop(&mut self) {
        unsafe {
            let _ = VirtualFree(self.0 as *mut _, 0, MEM_RELEASE);
        }
    }
}

fn pattern(words: &mut [u64], pass: u32, block: u64) {
    let mut x = splitmix((pass as u64) << 40 ^ block);
    for (i, w) in words.iter_mut().enumerate() {
        // xorshift: cheap enough to keep up with a fast NVMe drive on one thread
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *w = x ^ (block << 20 | i as u64);
    }
}

struct File(HANDLE);

impl Drop for File {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn at(offset: u64) -> OVERLAPPED {
    let mut o = OVERLAPPED::default();
    o.Anonymous.Anonymous.Offset = offset as u32;
    o.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    o
}

fn drive(run: &Run, w: usize, root: &str, s: &StorageSettings) {
    let me = &run.workers[w];
    let name = root.trim_end_matches('\\').to_string();
    // The system drive's root is not writable without administrator rights: use TEMP there.
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let dir = if name.eq_ignore_ascii_case(&system) {
        std::env::temp_dir()
    } else {
        let d = std::path::PathBuf::from(format!("{name}\\pcinfo-stress"));
        let _ = std::fs::create_dir_all(&d);
        d
    };
    let path = dir.join(format!("pcinfo-stress-{}.tmp", std::process::id()));
    let free = drives().into_iter().find(|d| d.root.eq_ignore_ascii_case(root)).map_or(0, |d| d.free);
    let size = ((s.megabytes << 20).min(free.saturating_sub(KEEP_FREE)) / BLOCK as u64) * BLOCK as u64;
    if size == 0 {
        run.error(w, format!("not enough free space on {name} (keeps 1 GiB free)"));
        return;
    }
    let h = match unsafe {
        CreateFileW(
            &HSTRING::from(path.as_os_str()),
            0x8000_0000 | 0x4000_0000, // GENERIC_READ | GENERIC_WRITE
            FILE_SHARE_NONE,
            None,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH | FILE_FLAG_DELETE_ON_CLOSE,
            None,
        )
    } {
        Ok(h) => File(h),
        Err(e) => {
            run.error(w, format!("cannot create the test file {}: {}", path.display(), e.message()));
            return;
        }
    };
    let (Some(mut wbuf), Some(mut rbuf)) = (Buf::new(BLOCK), Buf::new(BLOCK)) else {
        run.error(w, "out of memory for the I/O buffers");
        return;
    };
    run.note(format!("{name} test file {} at {}", super::cpu::bytes(size as usize), path.display()));
    me.active.store(true, Ordering::Relaxed);
    let blocks = size / BLOCK as u64;
    let mut pass = 0u32;
    let mut last = String::new();
    'run: while !run.stopped() && (s.passes == 0 || pass < s.passes) {
        // Write the whole file.
        let t = Instant::now();
        for b in 0..blocks {
            if run.stopped() {
                break 'run;
            }
            pattern(wbuf.words(), pass, b);
            let mut o = at(b * BLOCK as u64);
            let mut done = 0u32;
            if let Err(e) = unsafe { WriteFile(h.0, Some(wbuf.bytes()), Some(&mut done), Some(&mut o)) } {
                run.error(w, format!("pass {}: write failed at {}: {}", pass + 1, super::cpu::bytes((b * BLOCK as u64) as usize), e.message()));
                break 'run;
            }
            if b % 16 == 15 {
                run.set_status(format!("{name}: pass {}, writing {}%{last}", pass + 1, (b + 1) * 100 / blocks));
            }
        }
        let write = size as f64 / t.elapsed().as_secs_f64() / 1e9;
        // Read it back and compare.
        let t = Instant::now();
        for b in 0..blocks {
            if run.stopped() {
                break 'run;
            }
            let mut o = at(b * BLOCK as u64);
            let mut done = 0u32;
            if let Err(e) = unsafe { ReadFile(h.0, Some(rbuf.bytes()), Some(&mut done), Some(&mut o)) } {
                run.error(w, format!("pass {}: read failed at {}: {}", pass + 1, super::cpu::bytes((b * BLOCK as u64) as usize), e.message()));
                break 'run;
            }
            pattern(wbuf.words(), pass, b);
            if wbuf.words() != rbuf.words() {
                let bad: Vec<usize> = (0..BLOCK / 8).filter(|&i| wbuf.words()[i] != rbuf.words()[i]).collect();
                let i = bad[0];
                let (want, got) = (wbuf.words()[i], rbuf.words()[i]);
                run.error(
                    w,
                    format!(
                        "pass {}: {} wrong 8-byte words in the block at {}; first at offset {}: expected {want:016x}, read {got:016x}",
                        pass + 1,
                        bad.len(),
                        super::cpu::bytes((b * BLOCK as u64) as usize),
                        b * BLOCK as u64 + i as u64 * 8
                    ),
                );
            }
            if b % 16 == 15 {
                run.set_status(format!("{name}: pass {}, reading {}%{last}", pass + 1, (b + 1) * 100 / blocks));
            }
        }
        let read = size as f64 / t.elapsed().as_secs_f64() / 1e9;
        pass += 1;
        me.passes.fetch_add(1, Ordering::Relaxed);
        last = format!(" (last pass: write {write:.2} GB/s, read {read:.2} GB/s)");
        run.note(format!("{name} pass {pass} checked, write {write:.2} GB/s, read {read:.2} GB/s"));
        run.set_status(format!("{name}: {pass} passes{last}"));
    }
    me.active.store(false, Ordering::Relaxed);
    drop(h);
    if !name.eq_ignore_ascii_case(&system) {
        let _ = std::fs::remove_dir(&dir); // only if empty
    }
}
