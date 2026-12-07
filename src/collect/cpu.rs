//! CPU tab: identity, topology (cores, CCDs), caches incl. 3D V-Cache, instruction
//! sets and microcode. Live per-thread clocks and load are drawn by the UI from sensors.

use super::wmi_util as w;
use crate::model::{Level, Section, fmt_bytes};
use crate::win;
use std::arch::x86_64::__cpuid;

#[derive(Clone, Debug, Default)]
pub struct Topology {
    /// Logical processor indexes of each physical core (SMT siblings together).
    pub cores: Vec<Vec<u32>>,
    pub caches: Vec<Cache>,
    pub packages: usize,
}

#[derive(Clone, Debug)]
pub struct Cache {
    pub level: u8,
    pub kind: u32, // 0 unified, 1 instruction, 2 data
    pub size: u32,
    pub ways: u8,
    pub line: u16,
    pub threads: Vec<u32>,
}

fn mask_threads(group: u16, mask: u64) -> Vec<u32> {
    (0..64).filter(|b| mask & (1u64 << b) != 0).map(|b| group as u32 * 64 + b).collect()
}

/// Parses GetLogicalProcessorInformationEx(RelationAll).
pub fn topology() -> Topology {
    use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationAll};
    let mut len = 0u32;
    let mut t = Topology::default();
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationAll, None, &mut len);
        if len == 0 {
            return t;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        if GetLogicalProcessorInformationEx(RelationAll, Some(buf.as_mut_ptr().cast()), &mut len).is_err() {
            return t;
        }
        let b = std::slice::from_raw_parts(buf.as_ptr() as *const u8, len as usize);
        let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let mut off = 0usize;
        while off + 8 <= b.len() {
            let rel = u32_at(off);
            let size = u32_at(off + 4) as usize;
            if size == 0 || off + size > b.len() {
                break;
            }
            match rel {
                0 => {
                    // PROCESSOR_RELATIONSHIP: GroupCount @30, GroupMask[] @32 (16 bytes each)
                    let n = u16_at(off + 30) as usize;
                    let mut threads = Vec::new();
                    for g in 0..n {
                        let ga = off + 32 + g * 16;
                        threads.extend(mask_threads(u16_at(ga + 8), u64_at(ga)));
                    }
                    t.cores.push(threads);
                }
                2 => {
                    // CACHE_RELATIONSHIP: Level @8, Associativity @9, LineSize @10, CacheSize @12, Type @16,
                    // GroupCount @38, GroupMask[] @40
                    let n = (u16_at(off + 38) as usize).max(1);
                    let mut threads = Vec::new();
                    for g in 0..n {
                        let ga = off + 40 + g * 16;
                        if ga + 16 <= off + size {
                            threads.extend(mask_threads(u16_at(ga + 8), u64_at(ga)));
                        }
                    }
                    t.caches.push(Cache {
                        level: b[off + 8],
                        ways: b[off + 9],
                        line: u16_at(off + 10),
                        size: u32_at(off + 12),
                        kind: u32_at(off + 16),
                        threads,
                    });
                }
                3 => t.packages += 1,
                _ => {}
            }
            off += size;
        }
    }
    t
}

struct CpuId {
    vendor: String,
    family: u32,
    model: u32,
    stepping: u32,
}

/// "AuthenticAMD", "GenuineIntel"...
pub fn vendor() -> String {
    cpuid().vendor
}

pub fn is_amd() -> bool {
    vendor() == "AuthenticAMD"
}

fn cpuid() -> CpuId {
    let r0 = __cpuid(0);
    let mut v = Vec::new();
    for x in [r0.ebx, r0.edx, r0.ecx] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    let r1 = __cpuid(1);
    let base_family = (r1.eax >> 8) & 0xF;
    let ext_family = (r1.eax >> 20) & 0xFF;
    let base_model = (r1.eax >> 4) & 0xF;
    let ext_model = (r1.eax >> 16) & 0xF;
    let family = if base_family == 0xF { base_family + ext_family } else { base_family };
    let model = if base_family == 0xF || base_family == 0x6 { (ext_model << 4) | base_model } else { base_model };
    CpuId { vendor: String::from_utf8_lossy(&v).into_owned(), family, model, stepping: r1.eax & 0xF }
}

fn amd_codename(family: u32, model: u32) -> Option<&'static str> {
    Some(match (family, model) {
        (0x1A, 0x40..=0x4F) => "Granite Ridge (Zen 5)",
        (0x1A, 0x20..=0x2F) => "Strix Point (Zen 5)",
        (0x1A, 0x60..=0x6F) => "Krackan Point (Zen 5)",
        (0x1A, 0x70..=0x7F) => "Strix Halo (Zen 5)",
        (0x1A, 0x00..=0x1F) => "Turin (Zen 5)",
        (0x19, 0x61) => "Raphael (Zen 4)",
        (0x19, 0x74..=0x78) => "Phoenix (Zen 4)",
        (0x19, 0x44) => "Rembrandt (Zen 3+)",
        (0x19, 0x21) => "Vermeer (Zen 3)",
        (0x19, 0x50) => "Cezanne (Zen 3)",
        (0x17, 0x71) => "Matisse (Zen 2)",
        (0x17, 0x60) => "Renoir (Zen 2)",
        (0x17, 0x08) => "Pinnacle Ridge (Zen+)",
        (0x17, 0x01) => "Summit Ridge (Zen)",
        _ => return None,
    })
}

pub fn collect() -> Vec<Section> {
    let id = cpuid();
    let con = w::connect("ROOT\\CIMV2");
    let p = con
        .as_ref()
        .and_then(|c| w::query(c, "SELECT Name, MaxClockSpeed, SocketDesignation, NumberOfCores, NumberOfLogicalProcessors FROM Win32_Processor").into_iter().next())
        .unwrap_or_default();
    let name = w::s(&p, "Name").unwrap_or_default();
    let topo = topology();

    let mut ident = Section::new("Processor");
    ident.kv("Name", name.clone());
    ident.kv("Vendor", id.vendor.clone());
    if id.vendor == "AuthenticAMD"
        && let Some(c) = amd_codename(id.family, id.model)
    {
        ident.kv("Codename", c);
    }
    ident.kv("Family / model / stepping", format!("{:X}h / {:X}h / {:X}h", id.family, id.model, id.stepping));
    ident.kv_opt("Socket", w::s(&p, "SocketDesignation"));
    ident.kv_opt("Base clock", w::u64v(&p, "MaxClockSpeed").map(|m| format!("{m} MHz")));
    if let Some(b) = win::reg_binary(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "Update Revision")
        && b.len() >= 4
    {
        // AMD: 4 bytes, the revision itself. Intel: 8 bytes, the revision in the high dword.
        let lo = u32::from_le_bytes(b[0..4].try_into().unwrap());
        let hi = b.get(4..8).map_or(0, |h| u32::from_le_bytes(h.try_into().unwrap()));
        let rev = if hi != 0 { hi } else { lo };
        ident.kv_level(
            "Microcode",
            format!("0x{rev:08X}"),
            Level::Normal,
            Some("Loaded by the BIOS (AGESA) or by Windows; newer BIOS versions bring newer microcode.".into()),
        );
    }

    let mut layout = Section::new("Cores and CCDs");
    let smt = topo.cores.iter().any(|c| c.len() > 1);
    let threads: usize = topo.cores.iter().map(|c| c.len()).sum();
    layout.kv("Cores / threads", format!("{} / {}", topo.cores.len(), threads));
    layout.kv("SMT (Hyper-Threading)", if smt { "On" } else { "Off" });
    let l3s: Vec<&Cache> = topo.caches.iter().filter(|c| c.level == 3).collect();
    if id.vendor == "AuthenticAMD" && !l3s.is_empty() {
        layout.kv_level(
            "CCDs",
            l3s.len().to_string(),
            Level::Normal,
            Some("Each Zen CCD (core complex die) has its own L3 cache, so the number of L3 caches is the number of CCDs.".into()),
        );
    }
    for (i, l3) in l3s.iter().enumerate() {
        let cores: Vec<usize> = topo
            .cores
            .iter()
            .enumerate()
            .filter(|(_, c)| c.iter().any(|t| l3.threads.contains(t)))
            .map(|(n, _)| n)
            .collect();
        let vcache = l3.size as u64 >= 64 * 1024 * 1024;
        let label = if id.vendor == "AuthenticAMD" { format!("CCD {i}") } else { format!("L3 domain {i}") };
        layout.kv_level(
            label,
            format!(
                "cores {}, threads {}, L3 {}{}",
                range_text(&cores.iter().map(|&c| c as u32).collect::<Vec<_>>()),
                range_text(&l3.threads),
                fmt_bytes(l3.size as u64),
                if vcache { " — 3D V-Cache" } else { "" }
            ),
            if vcache { Level::Good } else { Level::Normal },
            vcache.then(|| {
                "This CCD carries stacked 3D V-Cache (64 MB on top of 32 MB). Games that fit in the large L3 run noticeably faster.".to_string()
            }),
        );
    }

    let mut cache = Section::new("Caches");
    for (level, kind, label) in [(1u8, 2u32, "L1 data"), (1, 1, "L1 instruction"), (2, 0, "L2"), (3, 0, "L3")] {
        let list: Vec<&Cache> = topo.caches.iter().filter(|c| c.level == level && c.kind == kind).collect();
        if list.is_empty() {
            continue;
        }
        let total: u64 = list.iter().map(|c| c.size as u64).sum();
        let one = list[0];
        let per = if list.iter().all(|c| c.size == one.size) {
            format!("{} × {}", list.len(), fmt_bytes(one.size as u64))
        } else {
            list.iter().map(|c| fmt_bytes(c.size as u64)).collect::<Vec<_>>().join(" + ")
        };
        let ways = if one.ways == 0xFF { "fully associative".to_string() } else { format!("{}-way", one.ways) };
        cache.kv(label, format!("{per} = {} ({ways}, {}-byte lines)", fmt_bytes(total), one.line));
    }

    let mut isa = Section::new("Instruction sets");
    let feats = instruction_sets();
    let level = if feats.contains(&"AVX-512F") && feats.contains(&"AVX-512BW") && feats.contains(&"AVX-512VL") && feats.contains(&"AVX-512DQ") {
        "x86-64-v4"
    } else if feats.contains(&"AVX2") && feats.contains(&"FMA3") && feats.contains(&"BMI2") {
        "x86-64-v3"
    } else if feats.contains(&"SSE4.2") && feats.contains(&"POPCNT") {
        "x86-64-v2"
    } else {
        "x86-64"
    };
    isa.kv("Microarchitecture level", level);
    let groups: [(&str, &[&str]); 5] = [
        ("SSE", &["SSE", "SSE2", "SSE3", "SSSE3", "SSE4.1", "SSE4.2", "SSE4a"]),
        ("AVX", &["AVX", "AVX2", "FMA3", "F16C", "AVX-VNNI"]),
        (
            "AVX-512",
            &["AVX-512F", "AVX-512CD", "AVX-512BW", "AVX-512DQ", "AVX-512VL", "AVX-512IFMA", "AVX-512VBMI", "AVX-512VBMI2", "AVX-512VNNI", "AVX-512BITALG", "AVX-512VPOPCNTDQ", "AVX-512BF16"],
        ),
        ("Crypto", &["AES-NI", "VAES", "PCLMULQDQ", "VPCLMULQDQ", "SHA", "GFNI", "RDRAND", "RDSEED"]),
        ("Bit manipulation", &["BMI1", "BMI2", "ADX", "LZCNT", "POPCNT", "MOVBE", "CMPXCHG16B"]),
    ];
    for (g, names) in groups {
        let have: Vec<&str> = names.iter().copied().filter(|n| feats.contains(n)).collect();
        isa.kv(g, if have.is_empty() { "—".to_string() } else { have.join(", ") });
    }

    let mut sensors = Section::new("Temperatures, voltages, power limits");
    if id.vendor == "AuthenticAMD" {
        sensors.note(
            "Through the free PawnIO driver (pawnio.eu), when PC Info runs as administrator: CPU temperature (Tctl and per \
             CCD), package power, and from the SMU (Ryzen 7000 / 9000) the core, SoC and other voltages, per-core clocks \
             and PPT / TDC / EDC against their limits. They are shown live on the Sensors tab.",
        );
    } else {
        sensors.note(
            "Not read on this CPU yet: PC Info reads CPU temperature and power on AMD Ryzen so far; Intel support is \
             planned. The Sensors tab shows the ACPI thermal zone, a rough temperature from the firmware.",
        );
    }

    vec![ident, layout, cache, isa, sensors]
}

/// "0-7" / "0, 2, 4" style text for a list of indexes.
pub fn range_text(v: &[u32]) -> String {
    if v.is_empty() {
        return String::new();
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    let contiguous = s.windows(2).all(|w| w[1] == w[0] + 1);
    if contiguous && s.len() > 2 {
        format!("{}-{}", s[0], s[s.len() - 1])
    } else {
        s.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ")
    }
}

fn instruction_sets() -> Vec<&'static str> {
    let mut v = Vec::new();
    macro_rules! f {
        ($feat:tt, $name:expr) => {
            if std::arch::is_x86_feature_detected!($feat) {
                v.push($name);
            }
        };
    }
    f!("sse", "SSE");
    f!("sse2", "SSE2");
    f!("sse3", "SSE3");
    f!("ssse3", "SSSE3");
    f!("sse4.1", "SSE4.1");
    f!("sse4.2", "SSE4.2");
    f!("sse4a", "SSE4a");
    f!("avx", "AVX");
    f!("avx2", "AVX2");
    f!("fma", "FMA3");
    f!("f16c", "F16C");
    f!("avxvnni", "AVX-VNNI");
    f!("avx512f", "AVX-512F");
    f!("avx512cd", "AVX-512CD");
    f!("avx512bw", "AVX-512BW");
    f!("avx512dq", "AVX-512DQ");
    f!("avx512vl", "AVX-512VL");
    f!("avx512ifma", "AVX-512IFMA");
    f!("avx512vbmi", "AVX-512VBMI");
    f!("avx512vbmi2", "AVX-512VBMI2");
    f!("avx512vnni", "AVX-512VNNI");
    f!("avx512bitalg", "AVX-512BITALG");
    f!("avx512vpopcntdq", "AVX-512VPOPCNTDQ");
    f!("avx512bf16", "AVX-512BF16");
    f!("aes", "AES-NI");
    f!("vaes", "VAES");
    f!("pclmulqdq", "PCLMULQDQ");
    f!("vpclmulqdq", "VPCLMULQDQ");
    f!("sha", "SHA");
    f!("gfni", "GFNI");
    f!("rdrand", "RDRAND");
    f!("rdseed", "RDSEED");
    f!("bmi1", "BMI1");
    f!("bmi2", "BMI2");
    f!("adx", "ADX");
    f!("lzcnt", "LZCNT");
    f!("popcnt", "POPCNT");
    f!("movbe", "MOVBE");
    f!("cmpxchg16b", "CMPXCHG16B");
    v
}
