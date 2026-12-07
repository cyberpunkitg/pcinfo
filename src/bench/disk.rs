//! Drive benchmark: sequential (1 MiB blocks, 8 at once) and random (4 KB, 1 and 32 at
//! once) reads and writes on a 1 GiB test file, past Windows' cache (unbuffered I/O). The
//! file is created with FILE_FLAG_DELETE_ON_CLOSE, so it goes away even after a crash.
//! "N at once" is N threads, each with its own handle to the file.

use super::{Measured, Metric, Progress};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_NO_BUFFERING, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::IO::OVERLAPPED;
use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
use windows::core::HSTRING;

const FILE: u64 = 1 << 30;
const SEQ: usize = 1 << 20;
const RND: usize = 4096;
/// Seconds per random test.
const SECS: f64 = 4.0;
/// Free space left on the drive.
const KEEP_FREE: u64 = 1 << 30;

/// Page-aligned buffer (unbuffered I/O needs sector alignment).
struct Buf(*mut u8);

impl Buf {
    fn new(len: usize, seed: u64) -> Option<Buf> {
        let p = unsafe { VirtualAlloc(None, len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) } as *mut u8;
        if p.is_null() {
            return None;
        }
        // Random data: a drive that compresses gets no shortcut.
        let words = unsafe { std::slice::from_raw_parts_mut(p as *mut u64, len / 8) };
        let mut x = seed | 1;
        for w in words {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *w = x;
        }
        Some(Buf(p))
    }
}

impl Drop for Buf {
    fn drop(&mut self) {
        unsafe {
            let _ = VirtualFree(self.0 as *mut _, 0, MEM_RELEASE);
        }
    }
}

struct File(HANDLE);

// The handle is only used by the thread that holds it, or for reads and writes at
// explicit offsets, which Windows allows from any thread.
unsafe impl Send for File {}
unsafe impl Sync for File {}

impl Drop for File {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open(path: &std::path::Path, create: bool) -> Result<File, String> {
    let mut flags = FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_NO_BUFFERING;
    if create {
        flags |= FILE_FLAG_DELETE_ON_CLOSE;
    }
    unsafe {
        CreateFileW(
            &HSTRING::from(path.as_os_str()),
            0x8000_0000 | 0x4000_0000, // GENERIC_READ | GENERIC_WRITE
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            if create { CREATE_ALWAYS } else { OPEN_EXISTING },
            FILE_FLAGS_AND_ATTRIBUTES(flags.0),
            None,
        )
    }
    .map(File)
    .map_err(|e| format!("cannot open the test file {}: {}", path.display(), e.message()))
}

fn io(f: &File, buf: &Buf, len: usize, offset: u64, write: bool) -> Result<(), String> {
    let mut o = OVERLAPPED::default();
    o.Anonymous.Anonymous.Offset = offset as u32;
    o.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    let mut done = 0u32;
    let data = unsafe { std::slice::from_raw_parts_mut(buf.0, len) };
    let r = unsafe { if write { WriteFile(f.0, Some(data), Some(&mut done), Some(&mut o)) } else { ReadFile(f.0, Some(data), Some(&mut done), Some(&mut o)) } };
    r.map_err(|e| format!("{} failed at {offset}: {}", if write { "write" } else { "read" }, e.message()))
}

/// The whole file in 1 MiB blocks with `threads` threads; bytes per second.
fn sequential(path: &std::path::Path, threads: usize, write: bool, p: &Progress) -> Result<f64, String> {
    let blocks = FILE / SEQ as u64;
    let next = AtomicU64::new(0);
    let t = Instant::now();
    std::thread::scope(|sc| {
        let workers: Vec<_> = (0..threads)
            .map(|i| {
                let next = &next;
                sc.spawn(move || -> Result<(), String> {
                    let f = open(path, false)?;
                    let buf = Buf::new(SEQ, 0x5EED + i as u64).ok_or("out of memory")?;
                    loop {
                        let b = next.fetch_add(1, Ordering::Relaxed);
                        if b >= blocks || p.stopped() {
                            return Ok(());
                        }
                        io(&f, &buf, SEQ, b * SEQ as u64, write)?;
                    }
                })
            })
            .collect();
        workers.into_iter().try_for_each(|w| w.join().unwrap_or_else(|_| Err("a thread crashed".into())))
    })?;
    Ok(FILE as f64 / t.elapsed().as_secs_f64())
}

/// Random 4 KB blocks with `threads` threads for SECS; bytes per second.
fn random(path: &std::path::Path, threads: usize, write: bool, p: &Progress) -> Result<f64, String> {
    let ops = AtomicU64::new(0);
    let t = Instant::now();
    std::thread::scope(|sc| {
        let workers: Vec<_> = (0..threads)
            .map(|i| {
                let ops = &ops;
                sc.spawn(move || -> Result<(), String> {
                    let f = open(path, false)?;
                    let buf = Buf::new(RND, 0xB10C + i as u64).ok_or("out of memory")?;
                    let mut x = 0x9E37_79B9_7F4A_7C15u64 ^ (i as u64 + 1) * 0xD1B5_4A32_D192_ED03;
                    let slots = FILE / RND as u64;
                    let mut n = 0u64;
                    while t.elapsed().as_secs_f64() < SECS && !p.stopped() {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        io(&f, &buf, RND, (x % slots) * RND as u64, write)?;
                        n += 1;
                    }
                    ops.fetch_add(n, Ordering::Relaxed);
                    Ok(())
                })
            })
            .collect();
        workers.into_iter().try_for_each(|w| w.join().unwrap_or_else(|_| Err("a thread crashed".into())))
    })?;
    Ok(ops.load(Ordering::Relaxed) as f64 * RND as f64 / t.elapsed().as_secs_f64())
}

pub fn run(p: &Progress, root: &str) -> Measured {
    let drives = crate::stress::storage::drives();
    let Some(d) = drives.iter().find(|d| d.root.eq_ignore_ascii_case(root)) else {
        return Err(if root.is_empty() { "choose a drive".into() } else { format!("drive {root} not found") });
    };
    if d.free < FILE + KEEP_FREE {
        return Err(format!("not enough free space on {} (needs 2 GiB)", d.root));
    }
    let name = root.trim_end_matches('\\').to_string();
    // The system drive's root is not writable without administrator rights: use TEMP there.
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let own_dir = !name.eq_ignore_ascii_case(&system);
    let dir = if own_dir { std::path::PathBuf::from(format!("{name}\\pcinfo-bench")) } else { std::env::temp_dir() };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("pcinfo-bench-{}.tmp", std::process::id()));
    let result = (|| -> Result<Vec<Metric>, String> {
        // Holds the file (and deletes it when dropped).
        let _main = open(&path, true)?;
        let mut m = Vec::new();
        let steps: [(&str, bool, usize, bool); 6] = [
            ("Sequential write (1 MiB blocks, 8 at once)", true, 8, true),
            ("Sequential read (1 MiB blocks, 8 at once)", true, 8, false),
            ("Random read (4 KB, 1 at once)", false, 1, false),
            ("Random write (4 KB, 1 at once)", false, 1, true),
            ("Random read (4 KB, 32 at once)", false, 32, false),
            ("Random write (4 KB, 32 at once)", false, 32, true),
        ];
        for (i, (label, seq, threads, write)) in steps.into_iter().enumerate() {
            p.set(format!("{name} {}", label.to_lowercase()), i as f32 / steps.len() as f32);
            let bps = if seq { sequential(&path, threads, write, p)? } else { random(&path, threads, write, p)? };
            if p.stopped() {
                return Err("stopped".into());
            }
            m.push(Metric::new(label, bps / 1e6, "MB/s", true));
        }
        // Reads first in the list, as drive benchmarks show them.
        m.swap(0, 1);
        Ok(m)
    })();
    if own_dir {
        let _ = std::fs::remove_dir(&dir);
    }
    let metrics = result?;
    let label = if d.label.is_empty() { name.clone() } else { format!("{name} {}", d.label) };
    Ok((label, format!("1 GiB test file, {}", if d.removable { "removable drive" } else { "fixed drive" }), metrics))
}
