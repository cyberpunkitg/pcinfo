//! Windows Update: driver updates Microsoft offers for this PC and that are not installed
//! (Windows Update Agent COM API, `IsInstalled=0 and Type='Driver'`). The official source.
//! Searching asks Microsoft's servers and takes from a few seconds to a minute; it runs on
//! the check's thread. Updates the user hid in Windows Update are left out.

use super::{Kind, SystemInfo, UpdateItem, UpdateProvider};
use windows::Win32::Foundation::VARIANT_TRUE;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::UpdateAgent::{IUpdateSession, IWindowsDriverUpdate, UpdateSession};
use windows::core::{BSTR, Interface};

/// Opens Settings → Windows Update → Optional updates, where these drivers are installed.
const PAGE: &str = "ms-settings:windowsupdate-optionalupdates";

pub struct WindowsUpdate;

impl UpdateProvider for WindowsUpdate {
    fn name(&self) -> &'static str {
        "Windows Update"
    }

    fn beta(&self) -> bool {
        false
    }

    fn applies(&self, _sys: &SystemInfo) -> bool {
        true
    }

    fn check(&self, _sys: &SystemInfo) -> Result<Vec<UpdateItem>, String> {
        let fail = |what: &str, e: windows::core::Error| format!("{what}: {}", e.message());
        unsafe {
            // This thread's apartment; "already initialised" results are fine.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let session: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER).map_err(|e| fail("Windows Update is not available", e))?;
            let _ = session.SetClientApplicationID(&BSTR::from("PC Info"));
            let searcher = session.CreateUpdateSearcher().map_err(|e| fail("Windows Update search", e))?;
            let _ = searcher.SetOnline(VARIANT_TRUE);
            let result = searcher.Search(&BSTR::from("IsInstalled=0 and Type='Driver'")).map_err(|e| fail("Windows Update search failed", e))?;
            let updates = result.Updates().map_err(|e| fail("Windows Update search", e))?;
            let mut out = Vec::new();
            for i in 0..updates.Count().unwrap_or(0) {
                let Ok(u) = updates.get_Item(i) else { continue };
                if u.IsHidden().is_ok_and(|h| h.as_bool()) {
                    continue;
                }
                let title = u.Title().map(|t| String::from_utf16_lossy(&t)).unwrap_or_default();
                let driver = u.cast::<IWindowsDriverUpdate>().ok();
                let date = driver.as_ref().and_then(|d| d.DriverVerDate().ok()).and_then(ole_date);
                let severity = u.MsrcSeverity().ok().map(|s| String::from_utf16_lossy(&s)).filter(|s| !s.is_empty());
                let (component, latest) = split_title(&title);
                out.push(UpdateItem {
                    component,
                    kind: Kind::Driver,
                    current: None,
                    latest,
                    date,
                    severity,
                    url: Some(PAGE.into()),
                    source: self.name().into(),
                    status: super::Status::Available,
                    note: Some("Optional driver in Windows Update. The GPU maker's own driver may be newer than this one.".into()),
                });
            }
            Ok(out)
        }
    }
}

/// "Advanced Micro Devices, Inc. - Display - 32.0.21025.1024" → ("Advanced Micro Devices,
/// Inc. - Display", Some("32.0.21025.1024")); a title without a version stays whole.
/// "SAMSUNG ... Modem Driver Update (2.21.4.0)" → ("SAMSUNG ... Modem Driver Update",
/// Some("2.21.4.0")); a title without a version stays whole.
fn split_title(title: &str) -> (String, Option<String>) {
    let is_version = |t: &str| t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.chars().all(|c| c.is_ascii_digit() || c == '.');
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((head, tail)) = title.rsplit_once(" - ")
        && is_version(tail.trim())
    {
        return (head.trim().to_string(), Some(tail.trim().to_string()));
    }
    if let Some((head, tail)) = title.strip_suffix(')').and_then(|t| t.rsplit_once(" ("))
        && is_version(tail)
    {
        return (head.trim().to_string(), Some(tail.to_string()));
    }
    (title, None)
}

/// An OLE date (days since 1899-12-30) as YYYY-MM-DD.
fn ole_date(days: f64) -> Option<String> {
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?;
    (days > 1.0).then(|| base + chrono::Duration::days(days as i64)).map(|d| d.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_and_dates() {
        assert_eq!(split_title("Advanced Micro Devices, Inc. - Display - 32.0.21025.1024"), ("Advanced Micro Devices, Inc. - Display".into(), Some("32.0.21025.1024".into())));
        assert_eq!(split_title("Realtek Semiconductor Corp. - Extension - 6.0.9600.1"), ("Realtek Semiconductor Corp. - Extension".into(), Some("6.0.9600.1".into())));
        assert_eq!(split_title("SAMSUNG Electronics Co., Ltd.  Modem Driver Update (2.21.4.0)"), ("SAMSUNG Electronics Co., Ltd. Modem Driver Update".into(), Some("2.21.4.0".into())));
        assert_eq!(split_title("Intel - System - Bluetooth"), ("Intel - System - Bluetooth".into(), None));
        assert_eq!(ole_date(46347.0).as_deref(), Some("2026-11-21"));
        assert_eq!(ole_date(0.0), None);
    }
}
