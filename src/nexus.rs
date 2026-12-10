//! Nexus link: PC Info as an agent of the Nexus home hub (protocol: nexus/PROTOCOL.md).
//!
//! One background thread keeps a WebSocket to the hub: `hello` with this PC's name and
//! hardware, then `telemetry` from the sensor snapshot every few seconds. It runs only the
//! hub's allowlisted commands (shutdown, restart, sleep, lock, cancel_shutdown), checked
//! here a second time. Shutdown and restart never force programs closed: one with unsaved
//! work keeps Windows waiting, as when the user shuts down.

use crate::sensors::{Sensor, Shared};
use serde_json::{Value, json};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::handshake::HandshakeError;
use tungstenite::http::HeaderValue;
use tungstenite::{Message, WebSocket};

pub const DEFAULT_PORT: u16 = 8765;
const ACTIONS: [&str; 5] = ["shutdown", "restart", "sleep", "lock", "cancel_shutdown"];
const MAX_DELAY: u64 = 86_400;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Config {
    pub enabled: bool,
    /// What the user typed: "192.168.1.20", "hub.lan:8765" or a full ws:// URL.
    pub hub: String,
    pub device_id: String,
    pub token: String,
}

impl Config {
    fn ready(&self) -> bool {
        self.enabled && !self.hub.trim().is_empty() && !self.device_id.trim().is_empty() && !self.token.trim().is_empty()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Status {
    Off,
    Connecting,
    /// Connected, since this local time ("HH:MM").
    Online(String),
    /// Will retry by itself.
    Failed(String),
    /// The hub refused the device ID or token: waits for new settings.
    Refused(String),
}

static CONFIG: Mutex<Option<Config>> = Mutex::new(None);
static STATUS: Mutex<Status> = Mutex::new(Status::Off);
static LAST_COMMAND: Mutex<Option<String>> = Mutex::new(None);
/// Frame rate of the game the overlay thread follows, and when it was set.
static GAME_FPS: Mutex<Option<(f64, Instant)>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_config(c: Config) {
    *lock(&CONFIG) = Some(c);
}

pub fn status() -> Status {
    lock(&STATUS).clone()
}

fn set_status(s: Status) {
    *lock(&STATUS) = s;
}

/// The last command from the hub and what came of it, for the Settings page.
pub fn last_command() -> Option<String> {
    lock(&LAST_COMMAND).clone()
}

/// Whether the overlay thread should keep the frame trace running (for `fps`/`in_game`).
pub fn wants_frames() -> bool {
    lock(&CONFIG).as_ref().is_some_and(|c| c.ready())
}

/// Called by the overlay thread with the followed game's current frame rate (None: no game drawing).
pub fn set_game_fps(fps: Option<f64>) {
    *lock(&GAME_FPS) = fps.filter(|f| *f > 0.0).map(|f| (f, Instant::now()));
}

fn game_fps() -> Option<f64> {
    lock(&GAME_FPS).filter(|(_, t)| t.elapsed() < Duration::from_secs(3)).map(|(f, _)| f)
}

/// "192.168.1.20" -> "ws://192.168.1.20:8765/ws/agent"; a full ws:// or wss:// URL stays.
pub fn hub_url(input: &str) -> Result<String, String> {
    let s = input.trim().trim_end_matches('/');
    if s.is_empty() {
        return Err("no hub address".into());
    }
    let (scheme, rest) = match s.split_once("://") {
        Some(("ws" | "http", r)) => ("ws", r),
        Some(("wss" | "https", r)) => ("wss", r),
        Some((other, _)) => return Err(format!("unsupported address scheme: {other}")),
        None => ("ws", s),
    };
    let (host, path) = match rest.split_once('/') {
        Some((h, p)) => (h, format!("/{p}")),
        None => (rest, "/ws/agent".to_string()),
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err(format!("not an address: {input}"));
    }
    // A bare IPv6 address needs brackets to carry a port; bracketed or host:port keep theirs.
    let has_port = if host.starts_with('[') { host.contains("]:") } else { host.matches(':').count() == 1 };
    let host = if has_port { host.to_string() } else { format!("{host}:{DEFAULT_PORT}") };
    Ok(format!("{scheme}://{host}{path}"))
}

/// Starts the link thread; it idles until the link is turned on in Settings.
pub fn start(sensors: Shared) {
    let _ = std::thread::Builder::new().name("nexus".into()).spawn(move || run(sensors));
}

enum End {
    /// Settings changed: reconnect at once.
    Reconfigured,
    /// The hub went away; retry with backoff.
    Lost(String),
    /// Token or device ID refused; wait for new settings.
    Refused(String),
}

fn run(sensors: Shared) {
    // The first hello carries the GPU name and RAM size: wait for the first sensor sample
    // and the GPU list (looked up in the background), at most 10 s.
    let _ = crate::stress::gpu::gpus();
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until && !(lock(&sensors).snapshot.iter().any(|s| s.id == "mem.total") && crate::stress::gpu::test_gpu().is_some()) {
        std::thread::sleep(Duration::from_millis(250));
    }
    let mut backoff = 1u64;
    loop {
        let cfg = lock(&CONFIG).clone().filter(|c| c.ready());
        let Some(cfg) = cfg else {
            set_status(Status::Off);
            backoff = 1;
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        set_status(Status::Connecting);
        let end = match session(&cfg, &sensors) {
            Ok(end) => end,
            Err(e) => End::Lost(e),
        };
        match end {
            End::Reconfigured => {
                backoff = 1;
                continue;
            }
            End::Refused(e) => {
                set_status(Status::Refused(e));
                while lock(&CONFIG).as_ref() == Some(&cfg) {
                    std::thread::sleep(Duration::from_millis(500));
                }
                backoff = 1;
            }
            End::Lost(e) => {
                set_status(Status::Failed(format!("{e} (retrying in {backoff} s)")));
                let until = Instant::now() + Duration::from_secs(backoff);
                while Instant::now() < until && lock(&CONFIG).as_ref() == Some(&cfg) {
                    std::thread::sleep(Duration::from_millis(250));
                }
                backoff = (backoff * 2).min(30);
            }
        }
    }
}

fn io_wait(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

fn session(cfg: &Config, sensors: &Shared) -> Result<End, String> {
    let url = hub_url(&cfg.hub)?;
    if url.starts_with("wss://") {
        return Err("wss:// is not supported yet: use the hub's ws:// address".into());
    }
    let mut req = url.as_str().into_client_request().map_err(|e| format!("bad address: {e}"))?;
    let auth = HeaderValue::from_str(&format!("Bearer {}", cfg.token.trim())).map_err(|_| "the token has characters that cannot be sent".to_string())?;
    req.headers_mut().insert("Authorization", auth);
    let host = req.uri().host().unwrap_or_default().trim_matches(['[', ']']).to_string();
    let port = req.uri().port_u16().unwrap_or(DEFAULT_PORT);
    let addr = (host.as_str(), port).to_socket_addrs().map_err(|e| format!("cannot find {host}: {e}"))?.next().ok_or_else(|| format!("cannot find {host}"))?;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| format!("no connection to {host}:{port}: {e}"))?;
    let _ = stream.set_nodelay(true);
    stream.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    stream.set_write_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    let (mut ws, _) = match tungstenite::client(req, stream) {
        Ok(ok) => ok,
        Err(HandshakeError::Failure(tungstenite::Error::Http(r))) if r.status() == 401 => return Ok(End::Refused("the hub refused the token".into())),
        Err(HandshakeError::Failure(tungstenite::Error::Http(r))) if r.status() == 429 => return Err("too many failed attempts, the hub waits a few minutes".into()),
        Err(e) => return Err(format!("handshake failed: {e}")),
    };

    let snap = lock(sensors).snapshot.clone();
    ws.send(Message::text(hello(cfg, &snap).to_string())).map_err(|e| e.to_string())?;
    let welcome = loop {
        match ws.read() {
            Ok(Message::Text(t)) => break serde_json::from_str::<Value>(t.as_str()).unwrap_or_default(),
            Ok(Message::Close(f)) => return Ok(closed(f.map(|f| (u16::from(f.code), f.reason.to_string())))),
            Ok(_) => {}
            Err(e) if io_wait(&e) => return Err("the hub did not answer hello".into()),
            Err(e) => return Err(e.to_string()),
        }
    };
    match welcome["type"].as_str() {
        Some("welcome") => {}
        Some("error") => {
            let msg = format!("{} ({})", welcome["message"].as_str().unwrap_or("refused"), welcome["code"].as_str().unwrap_or("?"));
            return Ok(if matches!(welcome["code"].as_str(), Some("unauthorized" | "device_mismatch")) { End::Refused(msg) } else { End::Lost(msg) });
        }
        _ => return Err("unexpected first answer from the hub".into()),
    }
    let interval = Duration::from_secs(welcome["telemetry_interval"].as_u64().unwrap_or(5).clamp(2, 10));
    set_status(Status::Online(chrono::Local::now().format("%H:%M").to_string()));
    ws.get_mut().set_read_timeout(Some(Duration::from_millis(500))).map_err(|e| e.to_string())?;

    let mut next = Instant::now();
    loop {
        if lock(&CONFIG).as_ref() != Some(cfg) {
            let _ = ws.close(None);
            let _ = ws.flush();
            return Ok(End::Reconfigured);
        }
        if Instant::now() >= next {
            let snap = lock(sensors).snapshot.clone();
            ws.send(Message::text(telemetry(&snap, &|suffix| crate::stress::gpu::test_sensors(&snap, suffix).next().map(|s| s.value), game_fps(), uptime()).to_string()))
                .map_err(|e| format!("connection lost: {e}"))?;
            next += interval;
            if next < Instant::now() {
                next = Instant::now() + interval;
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => on_message(&mut ws, t.as_str())?,
            Ok(Message::Close(f)) => return Ok(closed(f.map(|f| (u16::from(f.code), f.reason.to_string())))),
            Ok(_) => {}
            Err(e) if io_wait(&e) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => return Ok(End::Lost("the hub closed the connection".into())),
            Err(e) => return Ok(End::Lost(format!("connection lost: {e}"))),
        }
        // Pongs queued by read() go out here.
        match ws.flush() {
            Err(e) if !io_wait(&e) => return Ok(End::Lost(format!("connection lost: {e}"))),
            _ => {}
        }
    }
}

fn closed(frame: Option<(u16, String)>) -> End {
    match frame {
        Some((4001, r)) => End::Refused(format!("the hub refused this device ({r})")),
        Some((4000, _)) => End::Lost("another copy connected as this device".into()),
        Some((4002, r)) => End::Lost(format!("protocol error: {r}")),
        Some((_, r)) if !r.is_empty() => End::Lost(format!("the hub closed the connection: {r}")),
        _ => End::Lost("the hub closed the connection".into()),
    }
}

fn on_message<S: std::io::Read + std::io::Write>(ws: &mut WebSocket<S>, text: &str) -> Result<(), String> {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    if v["type"].as_str() != Some("command") {
        return Ok(()); // welcome repeats, pong, error, future types: nothing to do
    }
    let id = v["id"].as_str().unwrap_or_default().to_string();
    let action = v["action"].as_str().unwrap_or_default().to_string();
    let delay = v["args"]["delay"].as_u64().unwrap_or(30).min(MAX_DELAY);
    let (ok, message, then) = command(&action, delay);
    ws.send(Message::text(json!({"type": "result", "id": id, "ok": ok, "message": message}).to_string())).map_err(|e| format!("connection lost: {e}"))?;
    *lock(&LAST_COMMAND) = Some(format!("{} {action}: {message}", chrono::Local::now().format("%H:%M")));
    // Actions that cut the connection run after the answer has gone out.
    if let Some(f) = then {
        let _ = std::thread::Builder::new().name("nexus-command".into()).spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            f();
        });
    }
    Ok(())
}

type Then = Option<Box<dyn FnOnce() + Send>>;

/// Runs one command: (ok, message for the panel, an action to run after answering).
fn command(action: &str, delay: u64) -> (bool, String, Then) {
    if !ACTIONS.contains(&action) {
        return (false, format!("Команда не поддерживается: {action}"), None);
    }
    // PCINFO_NEXUS_DRY=1: answer as if done, change nothing (for testing against a hub).
    if std::env::var_os("PCINFO_NEXUS_DRY").is_some() {
        return (true, format!("Тест: {action} (delay {delay} s) не выполнено"), None);
    }
    match action {
        "shutdown" | "restart" => {
            let reboot = action == "restart";
            match win::shutdown(delay as u32, reboot) {
                Ok(()) => (true, format!("{} через {delay} с", if reboot { "Перезагрузка" } else { "Выключение" }), None),
                Err(e) => (false, format!("Windows отказала: {e}"), None),
            }
        }
        "cancel_shutdown" => match win::abort_shutdown() {
            Ok(()) => (true, "Выключение отменено".into(), None),
            Err(e) => (false, e, None),
        },
        "lock" => match win::lock() {
            Ok(()) => (true, "Экран заблокирован".into(), None),
            Err(e) => (false, format!("Не удалось заблокировать: {e}"), None),
        },
        "sleep" => (true, "Ухожу в сон".into(), Some(Box::new(win::sleep))),
        _ => unreachable!(),
    }
}

fn uptime() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() / 1000 }
}

fn hello(cfg: &Config, snap: &[Sensor]) -> Value {
    let laptop = snap.iter().any(|s| s.id.starts_with("battery.")) || !crate::collect::battery::all().is_empty();
    let mut info = serde_json::Map::new();
    info.insert("cpu".into(), crate::bench::cpu_name().into());
    if let Some(g) = crate::stress::gpu::test_gpu() {
        info.insert("gpu".into(), g.name.into());
    }
    if let Some(t) = snap.iter().find(|s| s.id == "mem.total") {
        info.insert("ram".into(), format!("{:.0} GB", t.value / (1u64 << 30) as f64).into());
    }
    json!({
        "type": "hello",
        "v": 1,
        "device_id": cfg.device_id.trim(),
        "name": std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into()),
        "kind": if laptop { "laptop" } else { "pc" },
        "os": os_name(),
        "agent": concat!("pcinfo/", env!("CARGO_PKG_VERSION")),
        "capabilities": ACTIONS,
        "info": info,
    })
}

/// "Windows 11 Pro 25H2" (the registry still says "Windows 10" on Windows 11).
fn os_name() -> String {
    const NT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let mut name = crate::win::reg_string(NT, "ProductName").unwrap_or_else(|| "Windows".into());
    let build: u32 = crate::win::reg_string(NT, "CurrentBuild").and_then(|b| b.parse().ok()).unwrap_or(0);
    if build >= 22000 {
        name = name.replace("Windows 10", "Windows 11");
    }
    match crate::win::reg_string(NT, "DisplayVersion") {
        Some(d) => format!("{name} {d}"),
        None => name,
    }
}

/// The protocol's telemetry message from a sensor snapshot. `gpu` finds a GPU sensor by its
/// id suffix (".temp", ".load"…) on the GPU PC Info tests with.
fn telemetry(snap: &[Sensor], gpu: &dyn Fn(&str) -> Option<f64>, fps: Option<f64>, uptime: u64) -> Value {
    let v = |id: &str| snap.iter().find(|s| s.id == id).map(|s| s.value);
    let battery = v("battery.0.charge");
    json!({
        "type": "telemetry",
        "cpu_load": v("cpu.load"),
        "cpu_temp": v("cpu.temp"),
        "gpu_load": gpu(".load").or_else(|| gpu(".usage")),
        "gpu_temp": gpu(".temp"),
        "gpu_power": gpu(".power").or_else(|| gpu(".tbp")),
        "ram_used": v("mem.used").map(|b| b as u64),
        "ram_total": v("mem.total").map(|b| b as u64),
        "battery": battery,
        // Positive rate: charging. No battery: unknown.
        "charging": battery.and(v("battery.0.rate").map(|r| r > 0.05)),
        "fps": fps,
        "in_game": fps.is_some(),
        "uptime": uptime,
    })
}

mod win {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows::Win32::Security::{AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
    use windows::Win32::System::Shutdown::{AbortSystemShutdownW, InitiateSystemShutdownExW, LockWorkStation, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER, SHTDN_REASON_MINOR_OTHER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{HSTRING, PCWSTR};

    fn shutdown_privilege() -> Result<(), String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).map_err(|e| e.message())?;
            let mut luid = LUID::default();
            let r = LookupPrivilegeValueW(PCWSTR::null(), SE_SHUTDOWN_NAME, &mut luid).and_then(|()| {
                let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
                AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None)
            });
            let _ = CloseHandle(token);
            r.map_err(|e| e.message())
        }
    }

    /// Shutdown or restart after `delay` seconds with Windows' own countdown notice.
    /// Programs are asked to close, never forced: unsaved work keeps Windows waiting.
    pub fn shutdown(delay: u32, reboot: bool) -> Result<(), String> {
        shutdown_privilege()?;
        let msg = HSTRING::from(if reboot { "Nexus: перезагрузка по команде с панели" } else { "Nexus: выключение по команде с панели" });
        unsafe { InitiateSystemShutdownExW(PCWSTR::null(), &msg, delay, false, reboot, SHTDN_REASON_FLAG_PLANNED | SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_OTHER) }.map_err(|e| e.message())
    }

    pub fn abort_shutdown() -> Result<(), String> {
        shutdown_privilege()?;
        unsafe { AbortSystemShutdownW(PCWSTR::null()) }.map_err(|e| {
            // ERROR_NO_SHUTDOWN_IN_PROGRESS
            if e.code().0 as u32 == 0x8007_045C { "Нечего отменять: выключение не запланировано".to_string() } else { e.message() }
        })
    }

    pub fn lock() -> Result<(), String> {
        unsafe { LockWorkStation() }.map_err(|e| e.message())
    }

    pub fn sleep() {
        unsafe {
            windows::Win32::System::Power::SetSuspendState(0, 0, 0);
        }
    }
}

/// DPAPI: the token is stored encrypted for this Windows user (hex in settings.json).
pub fn protect(secret: &str) -> String {
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptProtectData};
    if secret.is_empty() {
        return String::new();
    }
    let mut data = secret.as_bytes().to_vec();
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if CryptProtectData(&input, windows::core::w!("PC Info Nexus token"), None, None, None, 0, &mut out).is_err() {
            return String::new();
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize);
        let hex = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(out.pbData.cast())));
        hex
    }
}

pub fn unprotect(hex: &str) -> String {
    use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CryptUnprotectData};
    let Some(mut data) = (0..hex.len() / 2).map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()).collect::<Option<Vec<u8>>>() else {
        return String::new();
    };
    if data.is_empty() {
        return String::new();
    }
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if CryptUnprotectData(&input, None, None, None, None, 0, &mut out).is_err() {
            return String::new();
        }
        let s = String::from_utf8_lossy(std::slice::from_raw_parts(out.pbData, out.cbData as usize)).to_string();
        let _ = windows::Win32::Foundation::LocalFree(Some(windows::Win32::Foundation::HLOCAL(out.pbData.cast())));
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::Unit;

    #[test]
    fn hub_addresses() {
        assert_eq!(hub_url("192.168.1.20").unwrap(), "ws://192.168.1.20:8765/ws/agent");
        assert_eq!(hub_url(" 192.168.1.20:9000 ").unwrap(), "ws://192.168.1.20:9000/ws/agent");
        assert_eq!(hub_url("http://hub.lan/").unwrap(), "ws://hub.lan:8765/ws/agent");
        assert_eq!(hub_url("ws://hub.lan:8765/ws/agent").unwrap(), "ws://hub.lan:8765/ws/agent");
        assert_eq!(hub_url("[fe80::1]").unwrap(), "ws://[fe80::1]:8765/ws/agent");
        assert_eq!(hub_url("[fe80::1]:1234").unwrap(), "ws://[fe80::1]:1234/ws/agent");
        assert!(hub_url("").is_err());
        assert!(hub_url("ftp://x").is_err());
        assert!(hub_url("my hub").is_err());
    }

    #[test]
    fn telemetry_from_sensors() {
        let snap = vec![
            Sensor::one("cpu.load", Unit::Percent, 37.5),
            Sensor::one("cpu.temp", Unit::Celsius, 71.0),
            Sensor::one("mem.used", Unit::Bytes, 17.0 * (1u64 << 30) as f64),
            Sensor::one("mem.total", Unit::Bytes, 32.0 * (1u64 << 30) as f64),
        ];
        let gpu = |s: &str| match s {
            ".temp" => Some(66.0),
            ".usage" => Some(97.0),
            ".tbp" => Some(287.0),
            _ => None,
        };
        let t = telemetry(&snap, &gpu, Some(144.0), 3600);
        assert_eq!(t["type"], "telemetry");
        assert_eq!(t["cpu_load"], 37.5);
        assert_eq!(t["gpu_load"], 97.0);
        assert_eq!(t["gpu_power"], 287.0);
        assert_eq!(t["ram_total"], 32u64 << 30);
        assert_eq!(t["in_game"], true);
        assert_eq!(t["battery"], Value::Null);
        assert_eq!(t["charging"], Value::Null);

        let laptop = vec![Sensor::one("battery.0.charge", Unit::Percent, 64.0), Sensor::one("battery.0.rate", Unit::Watt, -12.5)];
        let t = telemetry(&laptop, &|_| None, None, 1);
        assert_eq!(t["battery"], 64.0);
        assert_eq!(t["charging"], false);
        assert_eq!(t["in_game"], false);
        assert_eq!(t["gpu_temp"], Value::Null);
    }

    #[test]
    fn only_allowlisted_commands_run() {
        let (ok, msg, then) = command("format_c", 0);
        assert!(!ok && then.is_none());
        assert!(msg.contains("format_c"));
    }

    /// The real Win32 path, harmless: with no shutdown pending, cancelling says so.
    #[test]
    #[ignore]
    fn hw_cancel_without_pending_shutdown() {
        let (ok, msg, _) = command("cancel_shutdown", 0);
        println!("{ok} {msg}");
        assert!(!ok);
        assert!(msg.starts_with("Нечего отменять"), "{msg}");
    }

    #[test]
    fn token_round_trip() {
        let hex = protect("secret-token-123");
        assert!(!hex.is_empty() && !hex.contains("secret"));
        assert_eq!(unprotect(&hex), "secret-token-123");
        assert_eq!(unprotect("zz"), "");
        assert_eq!(protect(""), "");
    }
}
