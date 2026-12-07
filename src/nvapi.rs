//! NVIDIA's NVAPI (`nvapi64.dll`, part of every NVIDIA driver), for what NVML does not
//! tell: here, whether a display runs G-SYNC. The DLL exports one function,
//! `nvapi_QueryInterface`, which hands out every other function by a number. Those numbers,
//! the signatures and the one structure are taken from NVIDIA's public NVAPI headers
//! (github.com/NVIDIA/nvapi, MIT, see THIRD_PARTY_NOTICES.md). Nothing of NVIDIA's is
//! shipped: without an NVIDIA driver nothing happens. Only reading functions are used.
//!
//! **Starting NVAPI may wake a sleeping laptop GPU** (like NVML), so callers ask only about
//! displays the NVIDIA GPU drives: a GPU that drives a display is awake anyway.

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::OnceLock;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{HSTRING, PCSTR};

/// `NvAPI_Status`: 0 is `NVAPI_OK`, errors are negative.
type Status = i32;
const OK: Status = 0;

/// Interface numbers from `nvapi_interface.h`.
const ID_INITIALIZE: u32 = 0x0150_e828;
const ID_GET_ERROR_MESSAGE: u32 = 0x6c2d_048c;
const ID_GET_INTERFACE_VERSION_STRING: u32 = 0x0105_3fa5;
const ID_DISP_GET_DISPLAY_ID_BY_DISPLAY_NAME: u32 = 0xae45_7190;
const ID_DISP_GET_VRR_INFO: u32 = 0xdf8f_da57;

/// `NvAPI_ShortString`.
type ShortString = [c_char; 64];

/// `NV_GET_VRR_INFO_V1`. The C bit fields fill `flags` from its lowest bit up.
#[repr(C)]
#[derive(Default)]
struct VrrInfoV1 {
    version: u32,
    flags: u32,
    reserved_ex: [u32; 4],
}

/// `MAKE_NVAPI_VERSION(NV_GET_VRR_INFO_V1, 1)`: the size in the low half, the version above.
const VRR_INFO_VER1: u32 = size_of::<VrrInfoV1>() as u32 | (1 << 16);

/// What `NvAPI_Disp_GetVRRInfo` says about one display, in the header's words.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VrrInfo {
    /// `bIsVRREnabled`: "VRR Mode is currently active on given display".
    pub enabled: bool,
    /// `bIsVRRPossible`: the display and its connection can do it.
    pub possible: bool,
    /// `bIsVRRRequested`: "VRR Mode is requested for the given display".
    pub requested: bool,
    /// `bIsVRRIndicatorEnabled`: the control panel's G-SYNC indicator overlay is on.
    pub indicator: bool,
    /// `bIsDisplayInVRRMode`: the display is in VRR mode right now.
    pub in_vrr_mode: bool,
}

impl VrrInfo {
    fn from_flags(f: u32) -> VrrInfo {
        VrrInfo { enabled: f & 1 != 0, possible: f & 2 != 0, requested: f & 4 != 0, indicator: f & 8 != 0, in_vrr_mode: f & 16 != 0 }
    }
}

type Query = unsafe extern "C" fn(u32) -> *mut c_void;

pub struct NvApi {
    error_message: Option<unsafe extern "C" fn(Status, *mut ShortString) -> Status>,
    version_string: Option<unsafe extern "C" fn(*mut ShortString) -> Status>,
    display_id_by_name: Option<unsafe extern "C" fn(*const c_char, *mut u32) -> Status>,
    vrr_info: Option<unsafe extern "C" fn(u32, *mut VrrInfoV1) -> Status>,
}

/// One function by its interface number; None when this driver does not have it.
unsafe fn query<F: Copy>(q: Query, id: u32) -> Option<F> {
    let p = unsafe { q(id) };
    // SAFETY: every F used here is an `unsafe extern "C" fn` (pointer sized).
    (!p.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, F>(&p) })
}

/// Whether the driver's nvapi64.dll is there (loads it, does not start NVAPI).
pub fn installed() -> bool {
    unsafe { LoadLibraryExW(&HSTRING::from("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_ok()
}

/// NVAPI, started on first use. See the module notes on sleeping laptop GPUs.
pub fn get() -> Result<&'static NvApi, String> {
    static NVAPI: OnceLock<Result<NvApi, String>> = OnceLock::new();
    NVAPI
        .get_or_init(|| unsafe {
            let lib = LoadLibraryExW(&HSTRING::from("nvapi64.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map_err(|_| "the NVIDIA driver's nvapi64.dll was not found".to_string())?;
            let q: Query = GetProcAddress(lib, PCSTR(c"nvapi_QueryInterface".as_ptr().cast()))
                .map(|f| std::mem::transmute(f))
                .ok_or("nvapi64.dll has no nvapi_QueryInterface")?;
            let init: unsafe extern "C" fn() -> Status = query(q, ID_INITIALIZE).ok_or("nvapi64.dll has no NvAPI_Initialize")?;
            let n = NvApi {
                error_message: query(q, ID_GET_ERROR_MESSAGE),
                version_string: query(q, ID_GET_INTERFACE_VERSION_STRING),
                display_id_by_name: query(q, ID_DISP_GET_DISPLAY_ID_BY_DISPLAY_NAME),
                vrr_info: query(q, ID_DISP_GET_VRR_INFO),
            };
            let r = init();
            if r != OK {
                return Err(format!("NVAPI did not start: {}", n.error(r)));
            }
            Ok(n)
        })
        .as_ref()
        .map_err(|e| e.clone())
}

fn text(s: &ShortString) -> String {
    unsafe { CStr::from_ptr(s.as_ptr()) }.to_string_lossy().trim().to_string()
}

impl NvApi {
    /// The driver's text for a status, with its number.
    pub fn error(&self, r: Status) -> String {
        let mut s: ShortString = [0; 64];
        match self.error_message {
            Some(f) if unsafe { f(r, &mut s) } == OK => format!("{} (status {r})", text(&s)),
            _ => format!("status {r}"),
        }
    }

    /// "NVidia Complete Version 1.10" or similar.
    pub fn version(&self) -> Option<String> {
        let mut s: ShortString = [0; 64];
        (unsafe { self.version_string?(&mut s) } == OK).then(|| text(&s))
    }

    /// NVAPI's display ID for a Windows display by its GDI name (`\\.\DISPLAY1`). The
    /// header's example drops the dot, so that form is tried second.
    pub fn display_id(&self, gdi: &str) -> Result<u32, String> {
        let f = self.display_id_by_name.ok_or("this driver has no NvAPI_DISP_GetDisplayIdByDisplayName")?;
        let short = gdi.strip_prefix(r"\\.\").map(|n| format!(r"\\{n}"));
        let mut last = String::new();
        for name in std::iter::once(gdi.to_string()).chain(short) {
            let Ok(c) = CString::new(name) else { continue };
            let mut id = 0u32;
            let r = unsafe { f(c.as_ptr(), &mut id) };
            if r == OK {
                return Ok(id);
            }
            last = self.error(r);
        }
        Err(last)
    }

    /// G-SYNC facts for a display ID (drivers 525 and newer).
    pub fn vrr(&self, display_id: u32) -> Result<VrrInfo, String> {
        let f = self.vrr_info.ok_or("this driver has no NvAPI_Disp_GetVRRInfo (it needs driver 525 or newer)")?;
        let mut v = VrrInfoV1 { version: VRR_INFO_VER1, ..Default::default() };
        match unsafe { f(display_id, &mut v) } {
            OK => Ok(VrrInfo::from_flags(v.flags)),
            r => Err(self.error(r)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vrr_struct_matches_the_header() {
        // version + one u32 of bit fields + reservedEx[4]
        assert_eq!(size_of::<VrrInfoV1>(), 24);
        assert_eq!(VRR_INFO_VER1, 0x0001_0018);
    }

    #[test]
    fn vrr_flags_in_header_order() {
        let v = VrrInfo::from_flags(0b10011);
        assert!(v.enabled && v.possible && !v.requested && !v.indicator && v.in_vrr_mode);
        assert_eq!(VrrInfo::from_flags(0), VrrInfo { enabled: false, possible: false, requested: false, indicator: false, in_vrr_mode: false });
    }
}
