//! Direct queries to physical drives through IOCTL_STORAGE_QUERY_PROPERTY:
//! NVMe SMART / Health log, drive temperature and TRIM support.
//!
//! The handle is opened with no access rights first: storage property queries
//! are FILE_ANY_ACCESS, so many of them work without administrator rights.

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::HSTRING;

const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
const PROP_TRIM: u32 = 8;
const PROP_DEVICE_PROTOCOL_SPECIFIC: u32 = 50;
const PROP_DEVICE_TEMPERATURE: u32 = 52;
const PROTOCOL_TYPE_NVME: u32 = 3;
const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;
const NVME_LOG_PAGE_HEALTH_INFO: u32 = 2;
const GENERIC_READ: u32 = 0x8000_0000;

pub struct Drive(HANDLE);

impl Drop for Drive {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Drive {
    /// Opens `\\.\PhysicalDriveN`. With `read`, asks for GENERIC_READ (needs admin).
    pub fn open(n: u32, read: bool) -> windows::core::Result<Drive> {
        Self::open_path(&format!(r"\\.\PhysicalDrive{n}"), read)
    }

    /// Opens a drive by any device path (a disk interface path, for one).
    pub fn open_path(path: &str, read: bool) -> windows::core::Result<Drive> {
        let path = HSTRING::from(path);
        let h = unsafe {
            CreateFileW(
                &path,
                if read { GENERIC_READ } else { 0 },
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )?
        };
        Ok(Drive(h))
    }

    fn query(&self, input: &[u8], out_len: usize) -> windows::core::Result<Vec<u8>> {
        let mut out = vec![0u8; out_len];
        let mut ret = 0u32;
        unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some(input.as_ptr().cast()),
                input.len() as u32,
                Some(out.as_mut_ptr().cast()),
                out.len() as u32,
                Some(&mut ret),
                None,
            )?;
        }
        out.truncate(ret as usize);
        Ok(out)
    }

    fn ask(&self, code: u32, out: &mut [u8]) -> Option<usize> {
        let mut ret = 0u32;
        unsafe { DeviceIoControl(self.0, code, None, 0, Some(out.as_mut_ptr().cast()), out.len() as u32, Some(&mut ret), None) }.ok()?;
        Some(ret as usize)
    }

    /// The N of `\\.\PhysicalDriveN`.
    pub fn number(&self) -> Option<u32> {
        // STORAGE_DEVICE_NUMBER { DeviceType, DeviceNumber, PartitionNumber }
        let mut b = [0u8; 12];
        (self.ask(IOCTL_STORAGE_GET_DEVICE_NUMBER, &mut b)? >= 8).then(|| u32::from_le_bytes([b[4], b[5], b[6], b[7]]))
    }

    pub fn size(&self) -> Option<u64> {
        // DISK_GEOMETRY_EX { DISK_GEOMETRY (24 bytes), DiskSize, ... }
        let mut b = [0u8; 256];
        (self.ask(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &mut b)? >= 32).then(|| u64::from_le_bytes(b[24..32].try_into().unwrap()))
    }

    /// STORAGE_PROPERTY_QUERY { PropertyId, QueryType = PropertyStandardQuery, AdditionalParameters }.
    fn standard_query(&self, prop: u32, out_len: usize) -> windows::core::Result<Vec<u8>> {
        let mut q = [0u8; 12];
        q[0..4].copy_from_slice(&prop.to_le_bytes());
        self.query(&q, out_len)
    }

    pub fn trim_supported(&self) -> Option<bool> {
        let b = self.standard_query(PROP_TRIM, 64).ok()?;
        b.get(8).map(|&v| v != 0)
    }

    /// Drive temperatures in °C: (current sensors, warning threshold, critical threshold).
    pub fn temperatures(&self) -> Option<DriveTemps> {
        let b = self.standard_query(PROP_DEVICE_TEMPERATURE, 512).ok()?;
        if b.len() < 24 {
            return None;
        }
        let i16_at = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]);
        let count = u16::from_le_bytes([b[12], b[13]]) as usize;
        let mut sensors = Vec::new();
        for i in 0..count {
            let o = 24 + i * 16;
            if o + 4 > b.len() {
                break;
            }
            sensors.push(i16_at(o + 2));
        }
        Some(DriveTemps { sensors, warning: i16_at(10), critical: i16_at(8) })
    }

    /// NVMe SMART / Health Information log page (512 bytes, NVMe spec §5.14.1.2).
    pub fn nvme_health(&self) -> windows::core::Result<NvmeHealth> {
        // STORAGE_PROPERTY_QUERY header (8 bytes) + STORAGE_PROTOCOL_SPECIFIC_DATA (40) + log (512).
        const PSD: usize = 40;
        let mut q = vec![0u8; 8 + PSD + 512];
        q[0..4].copy_from_slice(&PROP_DEVICE_PROTOCOL_SPECIFIC.to_le_bytes());
        let put = |q: &mut Vec<u8>, off: usize, v: u32| q[8 + off..8 + off + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut q, 0, PROTOCOL_TYPE_NVME);
        put(&mut q, 4, NVME_DATA_TYPE_LOG_PAGE);
        put(&mut q, 8, NVME_LOG_PAGE_HEALTH_INFO); // ProtocolDataRequestValue
        put(&mut q, 12, 0); // SubValue: low 32 bits of the offset inside the log page
        put(&mut q, 16, PSD as u32); // ProtocolDataOffset
        put(&mut q, 20, 512); // ProtocolDataLength
        let len = q.len();
        let out = self.query(&q, len)?;
        // Output: STORAGE_PROTOCOL_DATA_DESCRIPTOR { Version, Size, STORAGE_PROTOCOL_SPECIFIC_DATA }.
        let rd = |o: usize| u32::from_le_bytes(out[o..o + 4].try_into().unwrap()) as usize;
        if out.len() < 8 + PSD {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x8007_0018u32 as i32)));
        }
        let data_off = 8 + rd(8 + 16);
        let data_len = rd(8 + 20);
        if data_len < 512 || out.len() < data_off + 512 {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x8007_0018u32 as i32)));
        }
        Ok(NvmeHealth::parse(&out[data_off..data_off + 512]))
    }
}

pub struct DriveTemps {
    pub sensors: Vec<i16>,
    pub warning: i16,
    pub critical: i16,
}

#[derive(Clone, Debug)]
pub struct NvmeHealth {
    pub critical_warning: u8,
    pub temperature_c: i32,
    pub available_spare: u8,
    pub spare_threshold: u8,
    pub percentage_used: u8,
    pub data_units_read: u128,
    pub data_units_written: u128,
    pub host_reads: u128,
    pub host_writes: u128,
    pub controller_busy_min: u128,
    pub power_cycles: u128,
    pub power_on_hours: u128,
    pub unsafe_shutdowns: u128,
    pub media_errors: u128,
    pub error_log_entries: u128,
    pub warning_temp_min: u32,
    pub critical_temp_min: u32,
    pub temp_sensors_c: Vec<i32>,
}

impl NvmeHealth {
    fn parse(b: &[u8]) -> Self {
        let u128_at = |o: usize| u128::from_le_bytes(b[o..o + 16].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let k_to_c = |k: u16| k as i32 - 273;
        let temp_sensors_c = (0..8)
            .map(|i| u16::from_le_bytes([b[200 + i * 2], b[201 + i * 2]]))
            .filter(|&k| k != 0)
            .map(k_to_c)
            .collect();
        NvmeHealth {
            critical_warning: b[0],
            temperature_c: k_to_c(u16::from_le_bytes([b[1], b[2]])),
            available_spare: b[3],
            spare_threshold: b[4],
            percentage_used: b[5],
            data_units_read: u128_at(32),
            data_units_written: u128_at(48),
            host_reads: u128_at(64),
            host_writes: u128_at(80),
            controller_busy_min: u128_at(96),
            power_cycles: u128_at(112),
            power_on_hours: u128_at(128),
            unsafe_shutdowns: u128_at(144),
            media_errors: u128_at(160),
            error_log_entries: u128_at(176),
            warning_temp_min: u32_at(192),
            critical_temp_min: u32_at(196),
            temp_sensors_c,
        }
    }

    /// Human-readable list of set "Critical Warning" bits.
    pub fn critical_warning_text(&self) -> Vec<&'static str> {
        const BITS: [&str; 6] = [
            "available spare is below the threshold",
            "temperature is outside the safe range",
            "reliability is degraded by media errors",
            "drive has switched to read-only mode",
            "volatile memory backup has failed",
            "persistent memory region is read-only",
        ];
        (0..6).filter(|i| self.critical_warning & (1 << i) != 0).map(|i| BITS[i]).collect()
    }
}
