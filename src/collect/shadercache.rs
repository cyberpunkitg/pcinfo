//! Shader caches of DirectX and the AMD / NVIDIA drivers: how much room they take, and
//! clearing them when the user asks (games rebuild them; a stale cache after a driver
//! update can cause stutter or crashes).

use std::path::{Path, PathBuf};

/// (who, folder) for every cache folder that exists on this PC.
pub fn dirs() -> Vec<(&'static str, PathBuf)> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut out = Vec::new();
    if let Some(l) = env("LOCALAPPDATA") {
        out.push(("DirectX", l.join("D3DSCache")));
        for d in ["DxCache", "DxcCache", "VkCache", "GLCache", "OglCache"] {
            out.push(("AMD", l.join("AMD").join(d)));
        }
        for d in ["DXCache", "GLCache"] {
            out.push(("NVIDIA", l.join("NVIDIA").join(d)));
        }
        // LocalLow sits next to Local.
        if let Some(low) = l.parent().map(|p| p.join("LocalLow").join("NVIDIA").join("PerDriverVersion")) {
            out.push(("NVIDIA", low.join("DXCache")));
            out.push(("NVIDIA", low.join("GLCache")));
        }
    }
    if let Some(pd) = env("ProgramData") {
        out.push(("NVIDIA", pd.join("NVIDIA Corporation").join("NV_Cache")));
    }
    out.retain(|(_, p)| p.is_dir());
    out
}

fn walk(dir: &Path, f: &mut dyn FnMut(&Path, u64)) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        // Links are not followed: only what the folder itself holds.
        if t.is_symlink() {
            continue;
        }
        if t.is_dir() {
            walk(&e.path(), f);
        } else if let Ok(m) = e.metadata() {
            f(&e.path(), m.len());
        }
    }
}

/// Total size in bytes and per maker ("AMD 1.2 GB"), largest first.
pub fn sizes() -> (u64, Vec<(&'static str, u64)>) {
    let mut by: Vec<(&'static str, u64)> = Vec::new();
    for (who, d) in dirs() {
        let mut n = 0;
        walk(&d, &mut |_, len| n += len);
        match by.iter_mut().find(|(w, _)| *w == who) {
            Some(e) => e.1 += n,
            None => by.push((who, n)),
        }
    }
    by.retain(|(_, n)| *n > 0);
    by.sort_by(|a, b| b.1.cmp(&a.1));
    (by.iter().map(|(_, n)| n).sum(), by)
}

/// Deletes the files inside the cache folders (the folders stay). Files a running game or
/// the driver holds open are skipped. Returns (bytes freed, files skipped).
pub fn clear() -> (u64, u32) {
    let (mut freed, mut skipped) = (0u64, 0u32);
    for (_, d) in dirs() {
        walk(&d, &mut |p, len| {
            if std::fs::remove_file(p).is_ok() {
                freed += len;
            } else {
                skipped += 1;
            }
        });
        // Empty subfolders left behind (the top folder stays for the driver).
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    let _ = std::fs::remove_dir(e.path());
                }
            }
        }
    }
    (freed, skipped)
}

pub fn gb(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.1} GB", b as f64 / (1u64 << 30) as f64) } else { format!("{:.0} MB", b as f64 / (1u64 << 20) as f64) }
}

#[cfg(test)]
mod tests {
    /// This PC's caches (reads only).
    #[test]
    #[ignore]
    fn hw_sizes() {
        for (who, d) in super::dirs() {
            println!("{who}: {}", d.display());
        }
        let (total, by) = super::sizes();
        println!("total {} {:?}", super::gb(total), by);
    }
}
