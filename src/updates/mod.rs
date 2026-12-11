//! Driver and BIOS update checks. Only checking and a link to the maker's download page:
//! nothing is ever downloaded or installed (least of all a BIOS).
//!
//! Each [`UpdateProvider`] asks one source on its own: Windows Update (the official one),
//! NVIDIA, AMD, the board maker. A source that fails shows "could not check", the others go
//! on. The NVIDIA, AMD and ASUS sources are the web services the makers' own pages and
//! tools use, not documented APIs: they are marked beta in the UI and may change.
//!
//! The check runs on a thread of its own, 45 s after start (not slowing the start), at most
//! once a day; the result is kept in `%LOCALAPPDATA%\pcinfo\updates.json`.

mod amd;
mod asus;
pub mod cli;
mod http;
mod nvidia;
mod stubs;
pub mod version;
mod wu;

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::Duration;

/// How long after start the first check waits, and how old a result may get.
const FIRST_DELAY: Duration = Duration::from_secs(45);
const MAX_AGE_S: i64 = 24 * 3600;

/// What a found item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Driver,
    Bios,
    Firmware,
}

/// Whether an item needs attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// A newer version than the installed one.
    Available,
    UpToDate,
    /// The source answered, but the installed version could not be compared.
    Unknown,
}

/// One component and what its source says about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateItem {
    /// "NVIDIA GeForce RTX 3070 driver", "BIOS of ROG STRIX X870E-H GAMING WIFI7".
    pub component: String,
    pub kind: Kind,
    /// The installed version, if known.
    pub current: Option<String>,
    /// The newest version the source offers.
    pub latest: Option<String>,
    /// Release date of `latest`, YYYY-MM-DD.
    pub date: Option<String>,
    /// The source's severity wording ("Critical"), when it gives one.
    pub severity: Option<String>,
    /// The page to download from (opened in the browser, never fetched by PC Info).
    pub url: Option<String>,
    /// The provider's name.
    pub source: String,
    pub status: Status,
    /// A remark for the user ("Game Ready driver", "beta BIOS versions are not offered").
    pub note: Option<String>,
}

impl UpdateItem {
    /// A critical BIOS update: shown red in the Checkup.
    pub fn critical_bios(&self) -> bool {
        self.kind == Kind::Bios && self.status == Status::Available && self.severity.as_deref().is_some_and(|s| s.to_lowercase().contains("critical"))
    }
}

/// What one provider found, or why it could not check.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderReport {
    pub name: String,
    /// The source is an undocumented web service (badge "beta").
    pub beta: bool,
    pub items: Vec<UpdateItem>,
    pub error: Option<String>,
}

/// One whole check.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// Unix seconds.
    pub checked_at: i64,
    pub providers: Vec<ProviderReport>,
}

impl Report {
    pub fn available(&self) -> impl Iterator<Item = &UpdateItem> {
        self.providers.iter().flat_map(|p| &p.items).filter(|i| i.status == Status::Available)
    }
}

/// A graphics card as the providers need it.
#[derive(Clone, Debug)]
pub struct Gpu {
    /// "NVIDIA GeForce RTX 3070", "AMD Radeon RX 9070 XT".
    pub name: String,
    pub vendor: crate::hw::Vendor,
    pub device_id: u32,
    /// PCI revision (from the PnP id `REV_C0`).
    pub revision: Option<u32>,
    /// The version the vendor names its release by: AMD Software "26.11.2" (from ADLX),
    /// NVIDIA "621.47" (from Windows' driver version, so a sleeping laptop GPU stays asleep).
    pub release: Option<String>,
}

/// What the providers check against: read once per check.
#[derive(Clone, Debug, Default)]
pub struct SystemInfo {
    pub gpus: Vec<Gpu>,
    /// Board maker and model from SMBIOS ("ASUSTeK COMPUTER INC.", "ROG STRIX X870E-H GAMING WIFI7").
    pub board_maker: Option<String>,
    pub board_model: Option<String>,
    pub bios_version: Option<String>,
    /// YYYY-MM-DD.
    pub bios_date: Option<String>,
}

pub trait UpdateProvider {
    fn name(&self) -> &'static str;
    /// An undocumented source (beta badge, may break when the maker changes the service).
    fn beta(&self) -> bool {
        true
    }
    /// Whether this source has anything to say about this PC (no NVIDIA GPU: no NVIDIA check).
    fn applies(&self, sys: &SystemInfo) -> bool;
    fn check(&self, sys: &SystemInfo) -> Result<Vec<UpdateItem>, String>;
}

fn providers() -> Vec<Box<dyn UpdateProvider>> {
    vec![Box::new(wu::WindowsUpdate), Box::new(nvidia::Nvidia), Box::new(amd::Amd), Box::new(asus::AsusBios), Box::new(stubs::MsiBios), Box::new(stubs::GigabyteBios)]
}

/// Reads the GPUs, board and BIOS (one WMI connection, a few queries).
pub fn system_info() -> SystemInfo {
    use crate::collect::wmi_util::{connect, query, s};
    let mut sys = SystemInfo::default();
    let con = connect("ROOT\\CIMV2");
    let controllers = con.as_ref().map(|c| query(c, "SELECT Name, DriverVersion, PNPDeviceID FROM Win32_VideoController")).unwrap_or_default();
    let providers = crate::providers::gpu::all();
    for p in &providers {
        let g = p.gpu();
        // The Windows entry of this card: same vendor and device id in its PnP id.
        let tag = format!("VEN_{:04X}&DEV_{:04X}", g.vendor_id, g.device_id);
        let wmi = controllers.iter().find(|o| s(o, "PNPDeviceID").is_some_and(|id| id.to_uppercase().contains(&tag)));
        let pnp = wmi.and_then(|o| s(o, "PNPDeviceID")).unwrap_or_default().to_uppercase();
        let revision = pnp.split("REV_").nth(1).and_then(|r| u32::from_str_radix(r.get(..2)?, 16).ok());
        let windows_driver = wmi.and_then(|o| s(o, "DriverVersion"));
        let release = match g.vendor {
            crate::hw::Vendor::Nvidia => windows_driver.as_deref().and_then(crate::collect::gpu::nvidia_driver),
            _ => p.software_version(),
        };
        sys.gpus.push(Gpu { name: g.name.clone(), vendor: g.vendor, device_id: g.device_id, revision, release });
    }
    if let Some(c) = con.as_ref() {
        if let Some(b) = query(c, "SELECT Manufacturer, Product FROM Win32_BaseBoard").into_iter().next() {
            sys.board_maker = s(&b, "Manufacturer").map(|x| x.trim().to_string());
            sys.board_model = s(&b, "Product").map(|x| x.trim().to_string());
        }
        if let Some(b) = query(c, "SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS").into_iter().next() {
            sys.bios_version = s(&b, "SMBIOSBIOSVersion").map(|x| x.trim().to_string());
            // CIM date "20261122000000.000000+000".
            sys.bios_date = s(&b, "ReleaseDate").filter(|d| d.len() >= 8).map(|d| format!("{}-{}-{}", &d[..4], &d[4..6], &d[6..8]));
        }
    }
    sys
}

/// Asks every source that applies; a failing one does not stop the others.
pub fn check_all(sys: &SystemInfo) -> Report {
    let mut providers = Vec::new();
    for p in providers_for(sys) {
        let (items, error) = match p.check(sys) {
            Ok(items) => (items, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        providers.push(ProviderReport { name: p.name().to_string(), beta: p.beta(), items, error });
    }
    Report { checked_at: chrono::Utc::now().timestamp(), providers }
}

fn providers_for(sys: &SystemInfo) -> Vec<Box<dyn UpdateProvider>> {
    providers().into_iter().filter(|p| p.applies(sys)).collect()
}

// --- Cache and the background check ----------------------------------------------------

fn cache_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("pcinfo").join("updates.json"))
}

fn load_cache() -> Option<Report> {
    serde_json::from_slice(&std::fs::read(cache_path()?).ok()?).ok()
}

fn save_cache(r: &Report) {
    if let Some(p) = cache_path() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(r) {
            let _ = std::fs::write(p, json);
        }
    }
}

/// What the UI shows.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub report: Option<Report>,
    pub running: bool,
}

static STATE: Mutex<State> = Mutex::new(State { report: None, running: false });
/// Set by "Check now".
static NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn state() -> State {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Checks again soon (the background thread picks it up within a second).
pub fn check_now() {
    NOW.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Starts the background thread once. `on_change` asks the window to repaint; `toast`
/// says whether new finds give a tray notification (read at the time of the find).
pub fn start(on_change: impl Fn() + Send + 'static, toast: impl Fn() -> bool + Send + 'static) {
    static STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    STARTED.get_or_init(|| {
        let cached = load_cache();
        STATE.lock().unwrap_or_else(|e| e.into_inner()).report = cached;
        let _ = std::thread::Builder::new().name("update-check".into()).spawn(move || background(on_change, toast));
    });
}

fn background(on_change: impl Fn(), toast: impl Fn() -> bool) {
    lower_priority();
    let started = std::time::Instant::now();
    loop {
        let manual = NOW.swap(false, std::sync::atomic::Ordering::Relaxed);
        let last = STATE.lock().unwrap_or_else(|e| e.into_inner()).report.as_ref().map_or(0, |r| r.checked_at);
        let due = chrono::Utc::now().timestamp() - last >= MAX_AGE_S && started.elapsed() >= FIRST_DELAY;
        if manual || due {
            STATE.lock().unwrap_or_else(|e| e.into_inner()).running = true;
            on_change();
            let before = STATE.lock().unwrap_or_else(|e| e.into_inner()).report.clone();
            let report = check_all(&system_info());
            save_cache(&report);
            let fresh: Vec<String> = new_finds(before.as_ref(), &report).iter().map(|i| format!("{}: {}", i.component, i.latest.as_deref().unwrap_or("new version"))).collect();
            {
                let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
                st.report = Some(report);
                st.running = false;
            }
            on_change();
            if !fresh.is_empty() && toast() {
                let text = if fresh.len() == 1 { fresh[0].clone() } else { format!("{} updates found: see the Updates tab", fresh.len()) };
                crate::tray::notify("Driver / BIOS update available", &text);
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Items available now that were not available (in that version) at the last check.
pub fn new_finds<'a>(before: Option<&Report>, now: &'a Report) -> Vec<&'a UpdateItem> {
    now.available().filter(|i| !before.is_some_and(|b| b.available().any(|o| o.component == i.component && o.latest == i.latest))).collect()
}

fn lower_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Compares an installed and an offered version: Available, UpToDate, or Unknown when
/// either is missing or not comparable.
pub fn status_of(current: Option<&str>, latest: Option<&str>) -> Status {
    match (current, latest) {
        (Some(c), Some(l)) => match version::compare(c, l) {
            Some(std::cmp::Ordering::Less) => Status::Available,
            Some(_) => Status::UpToDate,
            None => Status::Unknown,
        },
        _ => Status::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(component: &str, latest: &str, status: Status) -> UpdateItem {
        UpdateItem { component: component.into(), kind: Kind::Driver, current: None, latest: Some(latest.into()), date: None, severity: None, url: None, source: "t".into(), status, note: None }
    }

    #[test]
    fn only_new_finds_are_new() {
        let rep = |items: Vec<UpdateItem>| Report { checked_at: 0, providers: vec![ProviderReport { name: "t".into(), beta: false, items, error: None }] };
        let before = rep(vec![item("GPU", "1.0", Status::Available)]);
        let same = rep(vec![item("GPU", "1.0", Status::Available)]);
        let newer = rep(vec![item("GPU", "1.1", Status::Available), item("BIOS", "2", Status::UpToDate)]);
        assert!(new_finds(Some(&before), &same).is_empty());
        assert_eq!(new_finds(Some(&before), &newer).len(), 1);
        assert_eq!(new_finds(None, &same).len(), 1);
    }

    #[test]
    fn critical_bios_only_when_available() {
        let mut i = item("BIOS", "2604", Status::Available);
        i.kind = Kind::Bios;
        i.severity = Some("Critical".into());
        assert!(i.critical_bios());
        i.status = Status::UpToDate;
        assert!(!i.critical_bios());
    }
}
