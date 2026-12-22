//! Thin wrappers over a few Win32 APIs: registry, DXGI adapters, elevation.

use windows::Win32::Foundation::{ERROR_SUCCESS, LUID};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR};

pub fn reg_string(key: &str, value: &str) -> Option<String> {
    reg_string_in(HKEY_LOCAL_MACHINE, key, value)
}

pub fn reg_string_in(root: HKEY, key: &str, value: &str) -> Option<String> {
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(root, &k, &v, RRF_RT_REG_SZ, None, None, Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2) + 1];
        if RegGetValueW(root, &k, &v, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut size))
            != ERROR_SUCCESS
        {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

/// Writes a string value under HKEY_CURRENT_USER (creates the key if needed).
pub fn hkcu_set_string(key: &str, value: &str, data: &str) -> Result<(), String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    let wide: Vec<u16> = data.encode_utf16().chain(std::iter::once(0)).collect();
    let r = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(value), REG_SZ.0, Some(wide.as_ptr().cast()), (wide.len() * 2) as u32)
    };
    if r == ERROR_SUCCESS { Ok(()) } else { Err(format!("registry write failed ({})", r.0)) }
}

pub fn hkcu_delete_value(key: &str, value: &str) -> Result<(), String> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW};
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(value)) };
    if r == ERROR_SUCCESS || r.0 == 2 { Ok(()) } else { Err(format!("registry delete failed ({})", r.0)) }
}

/// Lower-case executable names of running processes.
pub fn process_names() -> Vec<String> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let end = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            out.push(String::from_utf16_lossy(&e.szExeFile[..end]).to_lowercase());
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    out
}

/// When Windows last started (from the uptime counter).
pub fn boot_time() -> chrono::DateTime<chrono::Utc> {
    let up = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
    chrono::Utc::now() - chrono::Duration::milliseconds(up as i64)
}

pub fn reg_binary(key: &str, value: &str) -> Option<Vec<u8>> {
    use windows::Win32::System::Registry::RRF_RT_REG_BINARY;
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(HKEY_LOCAL_MACHINE, &k, &v, RRF_RT_REG_BINARY, None, None, Some(&mut size)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if RegGetValueW(HKEY_LOCAL_MACHINE, &k, &v, RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr().cast()), Some(&mut size))
            != ERROR_SUCCESS
        {
            return None;
        }
        buf.truncate(size as usize);
        Some(buf)
    }
}

pub fn reg_dword(key: &str, value: &str) -> Option<u32> {
    reg_dword_in(HKEY_LOCAL_MACHINE, key, value)
}

pub fn reg_dword_in(root: HKEY, key: &str, value: &str) -> Option<u32> {
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    let mut data = 0u32;
    let mut size = 4u32;
    let r = unsafe { RegGetValueW(root, &k, &v, RRF_RT_REG_DWORD, None, Some((&mut data as *mut u32).cast()), Some(&mut size)) };
    (r == ERROR_SUCCESS).then_some(data)
}

pub fn reg_key_exists(root: HKEY, key: &str) -> bool {
    use windows::Win32::System::Registry::{KEY_READ, RegCloseKey, RegOpenKeyExW};
    let mut h = HKEY::default();
    let ok = unsafe { RegOpenKeyExW(root, &HSTRING::from(key), None, KEY_READ, &mut h) } == ERROR_SUCCESS;
    if ok {
        unsafe {
            let _ = RegCloseKey(h);
        }
    }
    ok
}

#[derive(Clone, Debug)]
pub struct Adapter {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram: u64,
    pub luid: LUID,
    pub software: bool,
}

impl Adapter {
    /// LUID in the form PDH uses in GPU counter instance names: `luid_0x00000000_0x0000D1E2`.
    pub fn pdh_luid(&self) -> String {
        format!("luid_0x{:08X}_0x{:08X}", self.luid.HighPart as u32, self.luid.LowPart)
    }
}

/// Held while graphics drivers are being loaded or enumerated (DXGI factories, wgpu
/// instances, ADLX). Two threads doing that at once can deadlock inside the drivers: the
/// AMD Vulkan driver loading its DLLs on one thread while DXGI enumerates adapters on
/// another hung both for good. One at a time avoids it.
pub fn gfx_lock() -> std::sync::MutexGuard<'static, ()> {
    static GFX: std::sync::Mutex<()> = std::sync::Mutex::new(());
    GFX.lock().unwrap_or_else(|e| e.into_inner())
}

/// Hardware adapters as DXGI sees them (gives the real VRAM size, unlike WMI's 4 GB cap).
pub fn adapters() -> Vec<Adapter> {
    let mut out = Vec::new();
    let _gfx = gfx_lock();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            out.push(Adapter {
                name: String::from_utf16_lossy(&d.Description[..end]),
                vendor_id: d.VendorId,
                device_id: d.DeviceId,
                dedicated_vram: d.DedicatedVideoMemory as u64,
                luid: d.AdapterLuid,
                // DXGI_ADAPTER_FLAG_SOFTWARE = 2 (Microsoft Basic Render Driver)
                software: d.Flags & 2 != 0,
            });
        }
    }
    out
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin().as_bool() }
}

/// Starts an elevated copy of this program (UAC prompt) that takes over from this one, with
/// the same command-line arguments, in the tray if `hidden`. Returns true if it launched
/// (this copy has to quit then); false if UAC was declined or it failed.
pub fn relaunch_as_admin(hidden: bool) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = HSTRING::from(exe.as_os_str());
    let args = HSTRING::from(quote_args(crate::update::restart_args(hidden).into_iter()));
    let r = unsafe { ShellExecuteW(None, &HSTRING::from("runas"), &exe, &args, PCWSTR::null(), SW_SHOWNORMAL) };
    r.0 as isize > 32
}

/// Arguments joined into one Windows command line (quoted when they hold spaces or quotes).
fn quote_args(args: impl Iterator<Item = String>) -> String {
    args.map(|a| if a.is_empty() || a.contains([' ', '\t', '"']) { format!("\"{}\"", a.replace('"', "\\\"")) } else { a })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn vendor_name(id: u32) -> &'static str {
    match id {
        0x1002 => "AMD",
        0x10DE => "NVIDIA",
        0x8086 => "Intel",
        0x1414 => "Microsoft",
        _ => "Unknown",
    }
}

/// Physical memory free right now (bytes).
pub fn available_memory() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut st = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut st) }.ok()?;
    Some(st.ullAvailPhys)
}
