//! Read-only hardware access through PawnIO (https://pawnio.eu), a signed driver that runs
//! small verified modules and works with Memory integrity (HVCI) on. LibreHardwareMonitor,
//! FanControl and others install it; PC Info only uses it when it is already there.
//!
//! Three modules (LGPL-2.1, from namazso/PawnIO.Modules 0.2.12) are embedded in the program:
//! - `AMDFamily17.bin`: the AMD memory controller registers (memory timings) and the CPU
//!   temperature and energy counters. Only its read functions are called.
//! - `RyzenSMU.bin`: the SMU's power-management table (core voltages, clocks, FCLK/UCLK/
//!   MCLK, PPT/TDC/EDC). Only the table functions are called: find the table, ask the SMU
//!   to refresh it, read it. They send the SMU the same "transfer table" messages every
//!   monitoring tool uses; nothing is set.
//! - `IntelMSR.bin`: Intel's thermal, power (RAPL) and performance-status MSRs. The module
//!   can also write a few MSRs (power and turbo limits); PC Info only calls its read function.
//!
//! PawnIO only lets administrators open it, so this works when PC Info runs as administrator.

use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::{HSTRING, s};

static AMD_FAMILY17: &[u8] = include_bytes!("../assets/pawnio/AMDFamily17.bin");
static RYZEN_SMU: &[u8] = include_bytes!("../assets/pawnio/RyzenSMU.bin");
static INTEL_MSR: &[u8] = include_bytes!("../assets/pawnio/IntelMSR.bin");
static INTEL_MCHBAR: &[u8] = include_bytes!("../assets/pawnio/IntelMCHBAR.bin");
static SMBUS_PIIX4: &[u8] = include_bytes!("../assets/pawnio/SmbusPIIX4.bin");

type OpenFn = unsafe extern "system" fn(*mut HANDLE) -> i32;
type LoadFn = unsafe extern "system" fn(HANDLE, *const u8, usize) -> i32;
type ExecFn = unsafe extern "system" fn(HANDLE, *const u8, *const u64, usize, *mut u64, usize, *mut usize) -> i32;
type CloseFn = unsafe extern "system" fn(HANDLE) -> i32;

fn lib() -> Result<HMODULE, String> {
    let base = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let path = format!(r"{base}\PawnIO\PawnIOLib.dll");
    unsafe { LoadLibraryW(&HSTRING::from(path.as_str())) }.map_err(|_| "PawnIO is not installed".to_string())
}

/// An open PawnIO executor with one module loaded, plus the "Global\Access_PCI" mutex:
/// shared with other monitoring tools so register pairs and SMU messages of two programs
/// are not interleaved.
struct Executor {
    h: HANDLE,
    exec: ExecFn,
    close: CloseFn,
    pci_mutex: HANDLE,
}

unsafe impl Send for Executor {}

impl Drop for Executor {
    fn drop(&mut self) {
        unsafe {
            (self.close)(self.h);
            let _ = CloseHandle(self.pci_mutex);
        }
    }
}

impl Executor {
    fn open(module: &[u8], what: &str) -> Result<Executor, String> {
        let lib = lib()?;
        unsafe {
            let open: OpenFn = std::mem::transmute(GetProcAddress(lib, s!("pawnio_open")).ok_or("PawnIOLib has no pawnio_open")?);
            let load: LoadFn = std::mem::transmute(GetProcAddress(lib, s!("pawnio_load")).ok_or("PawnIOLib has no pawnio_load")?);
            let exec: ExecFn = std::mem::transmute(GetProcAddress(lib, s!("pawnio_execute")).ok_or("PawnIOLib has no pawnio_execute")?);
            let close: CloseFn = std::mem::transmute(GetProcAddress(lib, s!("pawnio_close")).ok_or("PawnIOLib has no pawnio_close")?);
            let mut h = HANDLE::default();
            let hr = open(&mut h);
            if hr < 0 {
                return Err(if hr as u32 == 0x8007_0005 {
                    "PawnIO needs PC Info to run as administrator".into()
                } else {
                    format!("opening PawnIO failed (0x{:08X})", hr as u32)
                });
            }
            let hr = load(h, module.as_ptr(), module.len());
            if hr < 0 {
                close(h);
                return Err(format!("the PawnIO {what} module did not load (0x{:08X})", hr as u32));
            }
            let pci_mutex = CreateMutexW(None, false, &HSTRING::from(r"Global\Access_PCI")).unwrap_or_default();
            Ok(Executor { h, exec, close, pci_mutex })
        }
    }

    /// Calls `name` (NUL-terminated); returns how many output cells were written.
    fn call(&self, name: &[u8], input: &[u64], out: &mut [u64]) -> Result<usize, String> {
        let mut n = 0usize;
        let hr = unsafe { (self.exec)(self.h, name.as_ptr(), input.as_ptr(), input.len(), out.as_mut_ptr(), out.len(), &mut n) };
        if hr < 0 {
            return Err(format!("PawnIO call failed (0x{:08X})", hr as u32));
        }
        Ok(n)
    }

    fn call1(&self, name: &[u8], input: &[u64]) -> Result<u64, String> {
        let mut out = [0u64; 1];
        match self.call(name, input, &mut out)? {
            0 => Err("PawnIO call returned nothing".into()),
            _ => Ok(out[0]),
        }
    }

    /// Runs `f` holding the shared PCI mutex (if another program holds it past 100 ms,
    /// goes ahead anyway rather than hanging the sensors).
    fn locked<T>(&self, f: impl FnOnce() -> T) -> T {
        let locked = !self.pci_mutex.is_invalid() && {
            let w = unsafe { WaitForSingleObject(self.pci_mutex, 100) };
            w == WAIT_OBJECT_0 || w == WAIT_ABANDONED
        };
        let r = f();
        if locked {
            unsafe {
                let _ = ReleaseMutex(self.pci_mutex);
            }
        }
        r
    }
}

/// An open PawnIO executor with the AMD family 17h-1Ah module loaded.
pub struct Amd {
    ex: Executor,
}

impl Amd {
    fn open() -> Result<Amd, String> {
        Executor::open(AMD_FAMILY17, "AMD").map(|ex| Amd { ex }).map_err(|e| if e.contains("did not load") { format!("{e}: not an AMD Zen CPU?") } else { e })
    }

    /// Reads a register in the System Management Network (memory controller, thermal...).
    pub fn smn(&self, addr: u32) -> Result<u32, String> {
        self.ex.locked(|| self.ex.call1(b"ioctl_read_smn\0", &[addr as u64]).map(|v| v as u32))
    }

    /// Reads one of the MSRs the module allows (energy counters, P-states...).
    pub fn msr(&self, msr: u32) -> Result<u64, String> {
        self.ex.call1(b"ioctl_read_msr\0", &[msr as u64])
    }
}

/// The shared executor, opened on first use. The error explains why it is not available.
pub fn amd() -> &'static Mutex<Result<Amd, String>> {
    static AMD: OnceLock<Mutex<Result<Amd, String>>> = OnceLock::new();
    AMD.get_or_init(|| Mutex::new(Amd::open()))
}

/// Runs `f` with the executor, or returns why it is not available.
pub fn with_amd<T>(f: impl FnOnce(&Amd) -> T) -> Result<T, String> {
    let g = amd().lock().unwrap_or_else(|e| e.into_inner());
    match &*g {
        Ok(a) => Ok(f(a)),
        Err(e) => Err(e.clone()),
    }
}

/// An open PawnIO executor with the Intel MSR module loaded.
pub struct Intel {
    ex: Executor,
}

impl Intel {
    fn open() -> Result<Intel, String> {
        Executor::open(INTEL_MSR, "Intel").map(|ex| Intel { ex }).map_err(|e| if e.contains("did not load") { format!("{e}: not an Intel CPU?") } else { e })
    }

    /// Reads one of the MSRs the module allows (thermal status, energy counters...) on the
    /// logical processor the calling thread runs on. Only the read function is ever called.
    pub fn msr(&self, msr: u32) -> Result<u64, String> {
        self.ex.call1(b"ioctl_read_msr\0", &[msr as u64])
    }

    /// The same on logical processor `cpu` (per-core MSRs: each core's temperature): the
    /// calling thread moves there for the read and goes back to where it may run after.
    pub fn msr_on(&self, cpu: u32, msr: u32) -> Result<u64, String> {
        let _pin = Pin::to(cpu)?;
        self.msr(msr)
    }
}

/// The calling thread kept on one logical processor until dropped; then its earlier
/// affinity is restored.
struct Pin {
    before: windows::Win32::System::SystemInformation::GROUP_AFFINITY,
}

impl Pin {
    fn to(cpu: u32) -> Result<Pin, String> {
        use windows::Win32::System::Kernel::PROCESSOR_NUMBER;
        use windows::Win32::System::SystemInformation::GROUP_AFFINITY;
        use windows::Win32::System::Threading::{GetCurrentProcessorNumberEx, GetCurrentThread, SetThreadGroupAffinity};
        let ga = GROUP_AFFINITY { Mask: 1usize << (cpu % 64), Group: (cpu / 64) as u16, Reserved: [0; 3] };
        let mut before = GROUP_AFFINITY::default();
        unsafe {
            if !SetThreadGroupAffinity(GetCurrentThread(), &ga, Some(&mut before)).as_bool() {
                return Err(format!("cannot move to logical processor {cpu}"));
            }
            // Windows moves the thread at once; check, and give it one more chance.
            let on = || {
                let n: PROCESSOR_NUMBER = GetCurrentProcessorNumberEx();
                n.Group as u32 * 64 + n.Number as u32 == cpu
            };
            if !on() {
                std::thread::yield_now();
            }
            if !on() {
                let _ = SetThreadGroupAffinity(GetCurrentThread(), &before, None);
                return Err(format!("did not get onto logical processor {cpu}"));
            }
        }
        Ok(Pin { before })
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
        unsafe {
            let _ = SetThreadGroupAffinity(GetCurrentThread(), &self.before, None);
        }
    }
}

pub fn intel() -> &'static Mutex<Result<Intel, String>> {
    static INTEL: OnceLock<Mutex<Result<Intel, String>>> = OnceLock::new();
    INTEL.get_or_init(|| Mutex::new(Intel::open()))
}

/// Runs `f` with the Intel executor, or returns why it is not available.
pub fn with_intel<T>(f: impl FnOnce(&Intel) -> T) -> Result<T, String> {
    let g = intel().lock().unwrap_or_else(|e| e.into_inner());
    match &*g {
        Ok(a) => Ok(f(a)),
        Err(e) => Err(e.clone()),
    }
}

/// An open PawnIO executor with the Intel MCHBAR module: read-only access to the memory
/// controller's registers (the module has no write function).
pub struct IntelMchbar {
    ex: Executor,
}

impl IntelMchbar {
    fn open() -> Result<IntelMchbar, String> {
        Executor::open(INTEL_MCHBAR, "Intel MCHBAR")
            .map(|ex| IntelMchbar { ex })
            .map_err(|e| if e.contains("did not load") { format!("{e}: this Intel CPU's memory controller is not supported by the module") } else { e })
    }

    /// One 32-bit register at `offset` in the MCHBAR window (4-byte aligned).
    pub fn dword(&self, offset: u32) -> Result<u32, String> {
        self.ex.call1(b"ioctl_read_dword\0", &[offset as u64]).map(|v| v as u32)
    }

    /// One 64-bit register at `offset` (8-byte aligned).
    pub fn qword(&self, offset: u32) -> Result<u64, String> {
        self.ex.call1(b"ioctl_read_qword\0", &[offset as u64])
    }
}

pub fn intel_mchbar() -> &'static Mutex<Result<IntelMchbar, String>> {
    static M: OnceLock<Mutex<Result<IntelMchbar, String>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(IntelMchbar::open()))
}

/// Runs `f` with the MCHBAR executor, or returns why it is not available.
pub fn with_intel_mchbar<T>(f: impl FnOnce(&IntelMchbar) -> T) -> Result<T, String> {
    let g = intel_mchbar().lock().unwrap_or_else(|e| e.into_inner());
    match &*g {
        Ok(a) => Ok(f(a)),
        Err(e) => Err(e.clone()),
    }
}

/// The RyzenSMU module: the SMU's power-management (PM) table.
pub struct Smu {
    ex: Executor,
    /// The module's code name number (17 = Granite Ridge, 16 = Raphael...).
    pub code_name: u64,
    /// The PM table's layout version, as the SMU reports it.
    pub version: u32,
}

impl Smu {
    fn open() -> Result<Smu, String> {
        let ex = Executor::open(RYZEN_SMU, "Ryzen SMU")?;
        let code_name = ex.call1(b"ioctl_get_code_name\0", &[])?;
        let mut out = [0u64; 2];
        ex.locked(|| ex.call(b"ioctl_resolve_pm_table\0", &[], &mut out)).map_err(|e| format!("the SMU did not say where its table is: {e}"))?;
        Ok(Smu { ex, code_name, version: out[0] as u32 })
    }

    /// The first `floats` values of the PM table, freshly refreshed by the SMU.
    pub fn table(&self, floats: usize) -> Result<Vec<f32>, String> {
        let cells = floats.div_ceil(2).min(512);
        let mut out = vec![0u64; cells];
        for _ in 0..3 {
            // The module fills the whole buffer; the count it reports is not relied on.
            self.ex.locked(|| {
                self.ex.call(b"ioctl_update_pm_table\0", &[], &mut [])?;
                self.ex.call(b"ioctl_read_pm_table\0", &[], &mut out)
            })?;
            let t: Vec<f32> = out.iter().flat_map(|c| [f32::from_bits(*c as u32), f32::from_bits((*c >> 32) as u32)]).take(floats).collect();
            // Right after a refresh request the table can still be empty.
            if t.iter().take(64).any(|v| *v != 0.0) {
                return Ok(t);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Err("the SMU table stayed empty".into())
    }
}

pub fn smu() -> &'static Mutex<Result<Smu, String>> {
    static SMU: OnceLock<Mutex<Result<Smu, String>>> = OnceLock::new();
    SMU.get_or_init(|| Mutex::new(Smu::open()))
}

pub fn with_smu<T>(f: impl FnOnce(&Smu) -> T) -> Result<T, String> {
    let g = smu().lock().unwrap_or_else(|e| e.into_inner());
    match &*g {
        Ok(s) => Ok(f(s)),
        Err(e) => Err(e.clone()),
    }
}

/// The AMD chipset's SMBus (FCH, "PIIX4" compatible) through the SmbusPIIX4 module: only
/// read transactions are sent (read byte, read word), only on port 0, the one the memory
/// modules' SPD hubs sit on. Every transaction holds "Global\Access_SMBUS.HTP.Method", the
/// mutex monitoring and RGB tools share, so two programs never mix their bytes on the bus;
/// if another program holds it, the read is skipped rather than forced.
pub struct Smbus {
    ex: Executor,
    mutex: HANDLE,
}

unsafe impl Send for Smbus {}

impl Drop for Smbus {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.mutex);
        }
    }
}

/// `I2C_SMBUS_READ` and the protocols of `ioctl_smbus_xfer`.
const SMBUS_READ: u64 = 1;
const SMBUS_BYTE_DATA: u64 = 2;
const SMBUS_WORD_DATA: u64 = 3;

impl Smbus {
    fn open() -> Result<Smbus, String> {
        let ex = Executor::open(SMBUS_PIIX4, "SMBus").map_err(|e| if e.contains("did not load") { format!("{e}: not an AMD chipset?") } else { e })?;
        let mutex = unsafe { CreateMutexW(None, false, &HSTRING::from(r"Global\Access_SMBUS.HTP.Method")) }.map_err(|e| e.to_string())?;
        Ok(Smbus { ex, mutex })
    }

    fn locked<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let w = unsafe { WaitForSingleObject(self.mutex, 200) };
        if w != WAIT_OBJECT_0 && w != WAIT_ABANDONED {
            return Err("another program is using the SMBus".into());
        }
        // Port 0 only: if something else switched the port, leave it alone.
        let port = self.ex.call1(b"ioctl_piix4_port_sel\0", &[u64::MAX]);
        let r = match port {
            Ok(0) => f(),
            Ok(p) => Err(format!("the SMBus is switched to port {p}")),
            Err(e) => Err(e),
        };
        unsafe {
            let _ = ReleaseMutex(self.mutex);
        }
        r
    }

    /// SMBus "read byte data" from device `addr` (7-bit), register `cmd`.
    pub fn read_byte(&self, addr: u8, cmd: u8) -> Result<u8, String> {
        self.locked(|| self.ex.call1(b"ioctl_smbus_xfer\0", &[addr as u64, SMBUS_READ, cmd as u64, SMBUS_BYTE_DATA]).map(|v| v as u8))
    }

    /// SMBus "read word data": register `cmd` in the low byte, `cmd + 1` in the high byte.
    pub fn read_word(&self, addr: u8, cmd: u8) -> Result<u16, String> {
        self.locked(|| self.ex.call1(b"ioctl_smbus_xfer\0", &[addr as u64, SMBUS_READ, cmd as u64, SMBUS_WORD_DATA]).map(|v| v as u16))
    }
}

pub fn smbus() -> &'static Mutex<Result<Smbus, String>> {
    static S: OnceLock<Mutex<Result<Smbus, String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Smbus::open()))
}

pub fn with_smbus<T>(f: impl FnOnce(&Smbus) -> T) -> Result<T, String> {
    let g = smbus().lock().unwrap_or_else(|e| e.into_inner());
    match &*g {
        Ok(s) => Ok(f(s)),
        Err(e) => Err(e.clone()),
    }
}

/// Whether the PawnIO driver is installed (whatever the rights of this process).
pub fn installed() -> bool {
    lib().is_ok()
}

#[cfg(test)]
mod tests {
    use super::Pin;
    use windows::Win32::System::Threading::GetCurrentProcessorNumberEx;

    fn current() -> u32 {
        let n = unsafe { GetCurrentProcessorNumberEx() };
        n.Group as u32 * 64 + n.Number as u32
    }

    /// A per-core MSR read needs the thread on that core: check the move, and that the
    /// thread may run anywhere again afterwards.
    #[test]
    fn pin_moves_and_restores() {
        let n = std::thread::available_parallelism().map_or(1, |n| n.get()) as u32;
        for cpu in [n - 1, 0, n / 2] {
            let pin = Pin::to(cpu).expect("pin");
            for _ in 0..100 {
                assert_eq!(current(), cpu);
                std::hint::black_box((0..1000).sum::<u32>());
            }
            drop(pin);
        }
        // Back to every processor: the thread is not stuck on the last one.
        let mut seen = std::collections::HashSet::new();
        let t = std::time::Instant::now();
        while seen.len() < 2 && t.elapsed().as_millis() < 2000 && n > 1 {
            seen.insert(current());
            std::thread::yield_now();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(n == 1 || seen.len() >= 2, "the thread stayed on {seen:?}");
    }
}
