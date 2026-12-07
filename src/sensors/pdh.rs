//! Minimal wrapper over Windows Performance Data Helper (PDH) counters.
//! English counter paths are used so it works on any Windows display language.

use windows::Win32::System::Performance::*;
use windows::core::HSTRING;

const FMT: PDH_FMT = PDH_FMT(0x0000_0200 | 0x0000_8000); // PDH_FMT_DOUBLE | PDH_FMT_NOCAP100

pub struct Query {
    h: PDH_HQUERY,
    counters: Vec<PDH_HCOUNTER>,
}

#[derive(Clone, Copy)]
pub struct Counter(usize);

impl Query {
    pub fn new() -> Option<Self> {
        let mut h = PDH_HQUERY::default();
        let r = unsafe { PdhOpenQueryW(windows::core::PCWSTR::null(), 0, &mut h) };
        (r == 0).then_some(Query { h, counters: Vec::new() })
    }

    /// Adds a counter (wildcard instances allowed). None if this PC has no such counter.
    pub fn add(&mut self, path: &str) -> Option<Counter> {
        let mut c = PDH_HCOUNTER::default();
        let r = unsafe { PdhAddEnglishCounterW(self.h, &HSTRING::from(path), 0, &mut c) };
        if r != 0 {
            eprintln!("PDH counter not available: {path} (0x{r:08X})");
            return None;
        }
        self.counters.push(c);
        Some(Counter(self.counters.len() - 1))
    }

    pub fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.h) == 0 }
    }

    /// All instances of a counter as (instance name, value).
    pub fn values(&self, c: Counter) -> Vec<(String, f64)> {
        let h = self.counters[c.0];
        let mut size = 0u32;
        let mut count = 0u32;
        unsafe {
            let r = PdhGetFormattedCounterArrayW(h, FMT, &mut size, &mut count, None);
            if r != PDH_MORE_DATA || size == 0 {
                return Vec::new();
            }
            // The buffer holds the item array followed by the name strings.
            let item = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let mut buf = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (size as usize).div_ceil(item) + 1];
            if PdhGetFormattedCounterArrayW(h, FMT, &mut size, &mut count, Some(buf.as_mut_ptr())) != 0 {
                return Vec::new();
            }
            buf.truncate(count as usize);
            buf.iter()
                .filter(|it| it.FmtValue.CStatus == 0 || it.FmtValue.CStatus == 1) // VALID / NEW_DATA
                .map(|it| (it.szName.to_string().unwrap_or_default(), it.FmtValue.Anonymous.doubleValue))
                .collect()
        }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.h);
        }
    }
}
