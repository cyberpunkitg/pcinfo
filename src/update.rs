//! Updates from the project's GitHub releases. Checking asks GitHub's public API for the
//! release list (no account, nothing about this PC is sent: only the "pcinfo" user agent).
//! Installing happens only when the user clicks: the new pcinfo.exe is downloaded,
//! checked against the SHA-256 digest GitHub lists for it, put in place of the running
//! one (Windows lets a running exe be renamed) and started; the old file is deleted on
//! the next start.

use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR};

const RELEASES: &str = "https://api.github.com/repos/cyberpunkitg/pcinfo/releases?per_page=10";
const ASSET: &str = "pcinfo.exe";
/// Argument of the new copy: the process id of the copy that installed it.
pub const AFTER_UPDATE_ARG: &str = "--after-update";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub name: String,
    pub notes: String,
    pub page: String,
    url: String,
    size: u64,
    sha256: String,
}

/// "v0.1.16" / "0.1.16" → [0, 1, 16].
fn parse_version(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches(['v', 'V']).split(['.', '-']).map_while(|p| p.parse().ok()).collect()
}

fn newer(candidate: &str, current: &str) -> bool {
    parse_version(candidate) > parse_version(current)
}

/// The newest release above the running version that has pcinfo.exe with a digest.
pub fn check() -> Result<Option<Release>, String> {
    let body = get(RELEASES, Some("Accept: application/vnd.github+json"), 4 << 20)?;
    let list: serde_json::Value = serde_json::from_slice(&body).map_err(|e| format!("GitHub's answer could not be read: {e}"))?;
    let current = env!("CARGO_PKG_VERSION");
    let mut best: Option<Release> = None;
    for r in list.as_array().into_iter().flatten() {
        if r["draft"].as_bool() == Some(true) {
            continue;
        }
        let tag = r["tag_name"].as_str().unwrap_or_default();
        if !newer(tag, current) || best.as_ref().is_some_and(|b| !newer(tag, &b.version)) {
            continue;
        }
        let Some(a) = r["assets"].as_array().into_iter().flatten().find(|a| a["name"].as_str() == Some(ASSET)) else { continue };
        let (Some(url), Some(digest)) = (a["browser_download_url"].as_str(), a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:"))) else { continue };
        if !url.starts_with("https://github.com/cyberpunkitg/pcinfo/releases/download/") {
            continue;
        }
        best = Some(Release {
            version: tag.trim_start_matches('v').to_string(),
            name: r["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(tag).to_string(),
            notes: r["body"].as_str().unwrap_or_default().to_string(),
            page: r["html_url"].as_str().unwrap_or_default().to_string(),
            url: url.to_string(),
            size: a["size"].as_u64().unwrap_or(0),
            sha256: digest.to_ascii_lowercase(),
        });
    }
    Ok(best)
}

/// Downloads the release, checks it and swaps it in. Then the caller starts it with
/// `restart()` and quits.
pub fn install(r: &Release) -> Result<(), String> {
    install_to(r, &std::env::current_exe().map_err(|e| e.to_string())?)
}

fn install_to(r: &Release, exe: &std::path::Path) -> Result<(), String> {
    let data = get(&r.url, None, 128 << 20)?;
    if r.size > 0 && data.len() as u64 != r.size {
        return Err(format!("The download is incomplete ({} of {} bytes).", data.len(), r.size));
    }
    let hash = sha256(&data)?;
    if hash != r.sha256 {
        return Err("The downloaded file does not match the release's SHA-256 digest; nothing was changed.".into());
    }
    if !data.starts_with(b"MZ") {
        return Err("The downloaded file is not a program; nothing was changed.".into());
    }
    let new = exe.with_extension("exe.new");
    let old = exe.with_extension("exe.old");
    std::fs::write(&new, &data).map_err(|e| format!("Could not write next to {}: {e}", exe.display()))?;
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(format!("Could not move the running copy aside: {e}"));
    }
    if let Err(e) = std::fs::rename(&new, exe) {
        // Put the running copy back.
        let _ = std::fs::rename(&old, exe);
        return Err(format!("Could not put the new copy in place: {e}"));
    }
    Ok(())
}

/// The arguments for a copy that takes over from this one: the same, minus the ones of
/// earlier restarts, hidden in the tray if `hidden`. It waits until this one has quit, so
/// it does not take this one for a second PC Info and quit itself (`single`).
pub fn restart_args(hidden: bool) -> Vec<String> {
    take_over_args(std::env::args().skip(1), hidden, std::process::id())
}

fn take_over_args(mut old: impl Iterator<Item = String>, hidden: bool, pid: u32) -> Vec<String> {
    let mut args = Vec::new();
    while let Some(a) = old.next() {
        if a == AFTER_UPDATE_ARG {
            old.next();
        } else if a != crate::autostart::TRAY_ARG && a != crate::GPU_RESET_ARG {
            args.push(a);
        }
    }
    if hidden {
        args.push(crate::autostart::TRAY_ARG.into());
    }
    args.extend([AFTER_UPDATE_ARG.into(), pid.to_string()]);
    args
}

/// Starts the (new) exe with this copy's arguments; it waits until this one has quit.
pub fn restart() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    std::process::Command::new(exe).args(restart_args(crate::tray::main_hidden())).spawn().is_ok()
}

/// At start: wait for the copy that started this one (`restart_args`) to quit, and delete
/// the file an update left. None if this is a normal start, else whether that copy still
/// runs after 15 s.
pub fn after_start() -> Option<bool> {
    let previous = std::env::args().skip_while(|a| a != AFTER_UPDATE_ARG).nth(1).and_then(|p| p.parse::<u32>().ok());
    let mut runs = false;
    if let Some(pid) = previous {
        use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                runs = WaitForSingleObject(h, 15_000) == WAIT_TIMEOUT;
                let _ = CloseHandle(h);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("exe.old");
        if old.exists() {
            let _ = std::fs::remove_file(old);
        }
    }
    previous.map(|_| runs)
}

fn sha256(data: &[u8]) -> Result<String, String> {
    use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut out = [0u8; 32];
    let st = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    if st.is_err() {
        return Err(format!("SHA-256 failed ({:#x})", st.0));
    }
    Ok(out.iter().map(|b| format!("{b:02x}")).collect())
}

struct Handle(*mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// HTTPS GET through WinHTTP (system proxy settings, redirects followed). At most `limit` bytes.
fn get(url: &str, header: Option<&str>, limit: usize) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("https://").ok_or("only https")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
    let fail = |what: &str| format!("{what} failed: {}", windows::core::Error::from_thread());
    unsafe {
        let session = Handle(WinHttpOpen(&HSTRING::from(concat!("pcinfo/", env!("CARGO_PKG_VERSION"))), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(fail("Opening WinHTTP"));
        }
        let con = Handle(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0));
        if con.0.is_null() {
            return Err(fail("Connecting"));
        }
        let req = Handle(WinHttpOpenRequest(con.0, &HSTRING::from("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return Err(fail("The request"));
        }
        if let Some(h) = header {
            let w: Vec<u16> = h.encode_utf16().collect();
            WinHttpAddRequestHeaders(req.0, &w, WINHTTP_ADDREQ_FLAG_ADD).map_err(|e| e.to_string())?;
        }
        WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(|e| format!("Could not reach {host}: {e}"))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|e| format!("No answer from {host}: {e}"))?;
        let mut status = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as _), &mut len, std::ptr::null_mut()).map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(match status {
                403 | 429 => "GitHub refuses for now (too many checks from this network): try later.".into(),
                _ => format!("{host} answered HTTP {status}."),
            });
        }
        let mut out = Vec::new();
        loop {
            let mut avail = 0u32;
            WinHttpQueryDataAvailable(req.0, &mut avail).map_err(|e| format!("The download stopped: {e}"))?;
            if avail == 0 {
                break;
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(req.0, out[start..].as_mut_ptr() as _, avail, &mut read).map_err(|e| format!("The download stopped: {e}"))?;
            out.truncate(start + read as usize);
            if out.len() > limit {
                return Err("The answer is larger than expected.".into());
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_arguments() {
        let args = |old: &[&str], hidden| take_over_args(old.iter().map(|a| a.to_string()), hidden, 7).join(" ");
        assert_eq!(args(&[], false), "--after-update 7");
        // The old copy's id must not stay: the new one would wait for the wrong process.
        assert_eq!(args(&["--tray", "--after-update", "5", "--gpu-reset", "--tab", "cpu"], false), "--tab cpu --after-update 7");
        assert_eq!(args(&["--after-update", "5"], true), "--tray --after-update 7");
    }

    #[test]
    fn versions() {
        assert!(newer("v0.1.16", "0.1.15"));
        assert!(newer("v0.2.0", "0.1.15"));
        assert!(newer("v0.1.15.1", "0.1.15"));
        assert!(!newer("v0.1.15", "0.1.15"));
        assert!(!newer("v0.1.9", "0.1.15"));
    }

    #[test]
    fn sha256_known() {
        assert_eq!(sha256(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    /// Asks GitHub (network).
    #[test]
    #[ignore]
    fn net_check() {
        let body = get(RELEASES, Some("Accept: application/vnd.github+json"), 4 << 20).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let first = &v[0];
        println!("{} digest {:?}", first["tag_name"], first["assets"][0]["digest"]);
        println!("check: {:?}", check().map(|r| r.map(|r| (r.version, r.size))));
        // The published 0.1.15 exe must match its digest.
        let a = first["assets"].as_array().unwrap().iter().find(|a| a["name"] == ASSET).unwrap();
        let data = get(a["browser_download_url"].as_str().unwrap(), None, 128 << 20).unwrap();
        assert_eq!(format!("sha256:{}", sha256(&data).unwrap()), a["digest"].as_str().unwrap());
        println!("downloaded {} bytes, digest matches", data.len());
        // The swap, on a stand-in file in the temp folder.
        let dir = std::env::temp_dir().join("pcinfo-update-test");
        let _ = std::fs::create_dir_all(&dir);
        let exe = dir.join("pcinfo.exe");
        std::fs::write(&exe, b"old").unwrap();
        let r = Release { version: "0.1.15".into(), name: String::new(), notes: String::new(), page: String::new(), url: a["browser_download_url"].as_str().unwrap().into(), size: a["size"].as_u64().unwrap(), sha256: a["digest"].as_str().unwrap()[7..].into() };
        install_to(&r, &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), data);
        assert_eq!(std::fs::read(dir.join("pcinfo.exe.old")).unwrap(), b"old");
        // A wrong digest changes nothing.
        let bad = Release { sha256: "00".repeat(32), ..r };
        assert!(install_to(&bad, &exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
        println!("swap ok");
    }
}
