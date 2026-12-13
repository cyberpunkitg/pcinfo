// Flat C API over AMD ADLX for the Rust side.
//
// Reads GPU info, live metrics, displays (FreeSync), SAM and what manual tuning the driver
// supports with its ranges. Writes only in three places: pc_adlx_setting_set (one setting of
// AMD Software, adlx_settings.h), pc_adlx_tuning_apply (manual GPU
// tuning, every value checked against the driver's range before anything changes) and
// pc_adlx_tuning_reset (back to factory settings).
// The C++ compiler handles ADLX's vtables, so Rust never depends on their layout.

#include <windows.h>
#include <cmath>
#include <cstdarg>
#include <cstdio>
#include <mutex>
#include <string>

#include "ADLX.h"
#include "ISystem1.h"
#include "ISystem2.h"
#include "ISystem3.h"
#include "IPerformanceMonitoring.h"
#include "IPerformanceMonitoring2.h"
#include "IPerformanceMonitoring3.h"
#include "IGPUTuning.h"
#include "IGPUTuning1.h"
#include "IGPUManualGFXTuning.h"
#include "IGPUManualPowerTuning.h"
#include "IGPUManualVRAMTuning.h"
#include "IGPUManualFanTuning.h"
#include "IGPUPresetTuning.h"
#include "IGPUAutoTuning.h"
#include "ISmartAccessMemory.h"
#include "IDisplays.h"
#include "IDisplays1.h"
#include "IDisplays2.h"
#include "IDisplaySettings.h"

using namespace adlx;

// ADLX's own ADLX_SUCCEEDED / ADLX_FAILED name their argument up to three times, so a call
// that failed ran three times (a getter, or a setter when tuning). These run it once.
static inline bool adlx_ok(ADLX_RESULT r) { return r == ADLX_OK || r == ADLX_ALREADY_ENABLED || r == ADLX_ALREADY_INITIALIZED; }
#undef ADLX_SUCCEEDED
#undef ADLX_FAILED
#define ADLX_SUCCEEDED(x) adlx_ok(x)
#define ADLX_FAILED(x) (!adlx_ok(x))

typedef void (*pc_kv_cb)(void* ctx, const char* section, const char* key, const char* value);

struct PcGpuMetrics {
    double usage, clock_mhz, vram_clock_mhz, temp_c, hotspot_c, mem_temp_c, intake_c;
    double power_w, board_power_w, fan_rpm, fan_duty, vram_mb, shared_mb, voltage_mv;
};

static std::mutex g_lock;
static HMODULE g_dll = nullptr;
static IADLXSystem* g_sys = nullptr;
static ADLXTerminate_Fn g_term = nullptr;
static IADLXGPUListPtr g_gpus;
static IADLXPerformanceMonitoringServicesPtr g_perf;
static bool g_incompatible = false;
// The driver's ADLX version (ADLX_MAKE_FULL_VER), 0 if it does not say.
static adlx_uint64 g_version = 0;

// The driver's ADLX is at least this version. An interface newer than the driver's ADLX, or
// a function added to one later, must not be called: an older driver can hand out an
// interface of the same name with fewer functions, and calling past its end runs unrelated
// code. (A Radeon 660M laptop crashed in IADLXGPU3::VRAMBitRate this way.) The versions
// are the "Minimum version" of AMD's ADLX reference, or the oldest driver a function was
// seen working on; when the driver does not report its version, only the original
// interfaces are used. (Adrenalin 26.11.2 reports ADLX 1.5.0.124, older than this SDK's 2.0.)
static bool adlx_at_least(unsigned major, unsigned minor, unsigned release = 0, unsigned build = 0) {
    return g_version >= ADLX_MAKE_FULL_VER(major, minor, release, build);
}

static IADLXGPUPtr gpu_at(int idx) {
    IADLXGPUPtr g;
    if (g_gpus && idx >= 0 && (adlx_uint)idx < g_gpus->Size()) g_gpus->At(g_gpus->Begin() + idx, &g);
    return g;
}

static void kv(pc_kv_cb cb, void* ctx, const char* sec, const char* key, const std::string& v) {
    if (!v.empty()) cb(ctx, sec, key, v.c_str());
}

static std::string s(const char* p) { return p ? std::string(p) : std::string(); }
static std::string num(long long v) { return std::to_string(v); }
static std::string range(const ADLX_IntRange& r) {
    char b[96];
    snprintf(b, sizeof b, "%d|%d|%d", r.minValue, r.maxValue, r.step);
    return b;
}

extern "C" {

// Returns 0 on success, else an ADLX_RESULT / -1 if the DLL is missing. `err` gets a message.
int pc_adlx_init(char* err, int errlen) {
    std::lock_guard<std::mutex> l(g_lock);
    if (g_sys) return 0;
    g_dll = LoadLibraryExW(ADLX_DLL_NAMEW, nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!g_dll) {
        snprintf(err, errlen, "amdadlx64.dll not found (no AMD driver)");
        return -1;
    }
    auto init = (ADLXInitialize_Fn)GetProcAddress(g_dll, ADLX_INIT_FUNCTION_NAME);
    auto init_incompat = (ADLXInitialize_Fn)GetProcAddress(g_dll, ADLX_INIT_WITH_INCOMPATIBLE_DRIVER_FUNCTION_NAME);
    g_term = (ADLXTerminate_Fn)GetProcAddress(g_dll, ADLX_TERMINATE_FUNCTION_NAME);
    if (!init) {
        snprintf(err, errlen, "ADLXInitialize not exported");
        return -1;
    }
    ADLX_RESULT r = init(ADLX_FULL_VERSION, &g_sys);
    if (ADLX_FAILED(r) && init_incompat) {
        r = init_incompat(ADLX_FULL_VERSION, &g_sys);
        g_incompatible = ADLX_SUCCEEDED(r);
    }
    if (ADLX_FAILED(r) || !g_sys) {
        snprintf(err, errlen, "ADLXInitialize failed (ADLX_RESULT %d)", (int)r);
        g_sys = nullptr;
        return (int)r;
    }
    auto query_version = (ADLXQueryFullVersion_Fn)GetProcAddress(g_dll, ADLX_QUERY_FULL_VERSION_FUNCTION_NAME);
    if (!query_version || ADLX_FAILED(query_version(&g_version))) g_version = 0;
    g_sys->GetGPUs(&g_gpus);
    g_sys->GetPerformanceMonitoringServices(&g_perf);
    return 0;
}

// The driver's ADLX version ("1.4.0.86"), or "" if unknown.
void pc_adlx_version(char* out, int len) {
    std::lock_guard<std::mutex> l(g_lock);
    if (!g_version) {
        if (len > 0) out[0] = 0;
        return;
    }
    snprintf(out, len, "%u.%u.%u.%u", (unsigned)(g_version >> 48) & 0xFFFF, (unsigned)(g_version >> 32) & 0xFFFF,
             (unsigned)(g_version >> 16) & 0xFFFF, (unsigned)g_version & 0xFFFF);
}

int pc_adlx_gpu_count() {
    std::lock_guard<std::mutex> l(g_lock);
    return g_gpus ? (int)g_gpus->Size() : 0;
}

// GPU identity, driver, VBIOS, memory and bus. Emits (section "", key, value).
void pc_adlx_gpu_info(int idx, pc_kv_cb cb, void* ctx) {
    std::lock_guard<std::mutex> l(g_lock);
    IADLXGPUPtr g = gpu_at(idx);
    if (!g) return;
    const char* p = nullptr;
    const char* p2 = nullptr;
    const char* p3 = nullptr;
    adlx_uint u = 0;
    const char* sec = "";
    if (ADLX_SUCCEEDED(g->Name(&p))) kv(cb, ctx, sec, "name", s(p));
    IADLXGPU1Ptr g1;
    if (adlx_at_least(1, 2)) g1 = IADLXGPU1Ptr(g);
    if (g1 && ADLX_SUCCEEDED(g1->ProductName(&p))) kv(cb, ctx, sec, "product_name", s(p));
    if (ADLX_SUCCEEDED(g->VendorId(&p))) kv(cb, ctx, sec, "vendor_id", s(p));
    if (ADLX_SUCCEEDED(g->DeviceId(&p))) kv(cb, ctx, sec, "device_id", s(p));
    if (ADLX_SUCCEEDED(g->RevisionId(&p))) kv(cb, ctx, sec, "revision_id", s(p));
    if (ADLX_SUCCEEDED(g->SubSystemVendorId(&p))) kv(cb, ctx, sec, "subsys_vendor_id", s(p));
    if (ADLX_SUCCEEDED(g->SubSystemId(&p))) kv(cb, ctx, sec, "subsys_id", s(p));
    if (ADLX_SUCCEEDED(g->PNPString(&p))) kv(cb, ctx, sec, "pnp", s(p));
    ADLX_GPU_TYPE t;
    if (ADLX_SUCCEEDED(g->Type(&t)))
        kv(cb, ctx, sec, "type", t == GPUTYPE_DISCRETE ? "Discrete" : t == GPUTYPE_INTEGRATED ? "Integrated" : "Unknown");
    if (ADLX_SUCCEEDED(g->TotalVRAM(&u))) kv(cb, ctx, sec, "vram_mb", num(u));
    if (ADLX_SUCCEEDED(g->VRAMType(&p))) kv(cb, ctx, sec, "vram_type", s(p));
    if (ADLX_SUCCEEDED(g->BIOSInfo(&p, &p2, &p3))) {
        kv(cb, ctx, sec, "bios_part", s(p));
        kv(cb, ctx, sec, "bios_version", s(p2));
        kv(cb, ctx, sec, "bios_date", s(p3));
    }
    if (g1) {
        ADLX_PCI_BUS_TYPE bt;
        if (ADLX_SUCCEEDED(g1->PCIBusType(&bt))) {
            const char* names[] = {"Unknown", "PCI", "AGP", "PCIe", "PCIe 2.0", "PCIe 3.0", "PCIe 4.0", "PCIe 5.0"};
            kv(cb, ctx, sec, "bus_type", (bt >= 0 && bt <= 7) ? names[bt] : "Unknown");
        }
        if (ADLX_SUCCEEDED(g1->PCIBusLaneWidth(&u))) kv(cb, ctx, sec, "bus_lanes", num(u));
    }
    IADLXGPU2Ptr g2;
    if (adlx_at_least(1, 4)) g2 = IADLXGPU2Ptr(g);
    if (g2) {
        if (ADLX_SUCCEEDED(g2->AMDSoftwareVersion(&p))) kv(cb, ctx, sec, "amd_software_version", s(p));
        if (ADLX_SUCCEEDED(g2->AMDSoftwareEdition(&p))) kv(cb, ctx, sec, "amd_software_edition", s(p));
        if (ADLX_SUCCEEDED(g2->DriverVersion(&p))) kv(cb, ctx, sec, "driver_version", s(p));
        if (ADLX_SUCCEEDED(g2->AMDWindowsDriverVersion(&p))) kv(cb, ctx, sec, "windows_driver_version", s(p));
        adlx_uint y = 0, m = 0, d = 0;
        if (ADLX_SUCCEEDED(g2->AMDSoftwareReleaseDate(&y, &m, &d))) {
            char b[32];
            snprintf(b, sizeof b, "%04u-%02u-%02u", y, m, d);
            kv(cb, ctx, sec, "amd_software_date", b);
        }
        ADLX_LUID luid;
        if (ADLX_SUCCEEDED(g2->LUID(&luid))) {
            char b[64];
            snprintf(b, sizeof b, "luid_0x%08X_0x%08X", (unsigned)luid.highPart, (unsigned)luid.lowPart);
            kv(cb, ctx, sec, "luid", b);
        }
    }
    IADLXGPU3Ptr g3;
    if (adlx_at_least(1, 5)) g3 = IADLXGPU3Ptr(g);
    if (g3) {
        if (ADLX_SUCCEEDED(g3->MicroArchitecture(&p))) kv(cb, ctx, sec, "micro_architecture", s(p));
    }
    // Peak VRAM bandwidth (GPU tab), seen working from ADLX 1.5.0.124. VRAMBitRate and
    // VRAMBandwidth are not called: nothing shows them, and VRAMBitRate is where the 660M
    // laptop crashed.
    if (g3 && adlx_at_least(1, 5, 0, 124)) {
        if (ADLX_SUCCEEDED(g3->HighestVRAMBandwidth(&u))) kv(cb, ctx, sec, "vram_bandwidth_max", num(u));
    }
    if (g_incompatible) kv(cb, ctx, sec, "incompatible_driver", "1");
}

// Current metrics; unsupported values are NaN.
int pc_adlx_gpu_metrics(int idx, PcGpuMetrics* out) {
    std::lock_guard<std::mutex> l(g_lock);
    const double nan = std::nan("");
    *out = PcGpuMetrics{nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan, nan};
    IADLXGPUPtr g = gpu_at(idx);
    if (!g || !g_perf) return -1;
    IADLXGPUMetricsSupportPtr sup;
    IADLXGPUMetricsPtr m;
    if (ADLX_FAILED(g_perf->GetSupportedGPUMetrics(g, &sup)) || ADLX_FAILED(g_perf->GetCurrentGPUMetrics(g, &m)))
        return -2;
    adlx_bool ok = false;
    adlx_double d = 0;
    adlx_int i = 0;
#define DBL(isSup, get, field) \
    if (ADLX_SUCCEEDED(sup->isSup(&ok)) && ok && ADLX_SUCCEEDED(m->get(&d))) out->field = d;
#define INT(isSup, get, field) \
    if (ADLX_SUCCEEDED(sup->isSup(&ok)) && ok && ADLX_SUCCEEDED(m->get(&i))) out->field = i;
    DBL(IsSupportedGPUUsage, GPUUsage, usage)
    INT(IsSupportedGPUClockSpeed, GPUClockSpeed, clock_mhz)
    INT(IsSupportedGPUVRAMClockSpeed, GPUVRAMClockSpeed, vram_clock_mhz)
    DBL(IsSupportedGPUTemperature, GPUTemperature, temp_c)
    DBL(IsSupportedGPUHotspotTemperature, GPUHotspotTemperature, hotspot_c)
    DBL(IsSupportedGPUIntakeTemperature, GPUIntakeTemperature, intake_c)
    DBL(IsSupportedGPUPower, GPUPower, power_w)
    DBL(IsSupportedGPUTotalBoardPower, GPUTotalBoardPower, board_power_w)
    INT(IsSupportedGPUFanSpeed, GPUFanSpeed, fan_rpm)
    INT(IsSupportedGPUVRAM, GPUVRAM, vram_mb)
    INT(IsSupportedGPUVoltage, GPUVoltage, voltage_mv)
    IADLXGPUMetricsSupport1Ptr sup1;
    IADLXGPUMetrics1Ptr m1;
    if (adlx_at_least(1, 3)) {
        sup1 = IADLXGPUMetricsSupport1Ptr(sup);
        m1 = IADLXGPUMetrics1Ptr(m);
    }
    if (sup1 && m1) {
        if (ADLX_SUCCEEDED(sup1->IsSupportedGPUMemoryTemperature(&ok)) && ok && ADLX_SUCCEEDED(m1->GPUMemoryTemperature(&d)))
            out->mem_temp_c = d;
    }
    IADLXGPUMetricsSupport2Ptr sup2;
    IADLXGPUMetrics2Ptr m2;
    if (adlx_at_least(1, 4)) {
        sup2 = IADLXGPUMetricsSupport2Ptr(sup);
        m2 = IADLXGPUMetrics2Ptr(m);
    }
    if (sup2 && m2) {
        if (ADLX_SUCCEEDED(sup2->IsSupportedGPUSharedMemory(&ok)) && ok && ADLX_SUCCEEDED(m2->GPUSharedMemory(&i)))
            out->shared_mb = i;
    }
    IADLXGPUMetricsSupport3Ptr sup3;
    IADLXGPUMetrics3Ptr m3;
    if (adlx_at_least(1, 5)) {
        sup3 = IADLXGPUMetricsSupport3Ptr(sup);
        m3 = IADLXGPUMetrics3Ptr(m);
    }
    if (sup3 && m3) {
        if (ADLX_SUCCEEDED(sup3->IsSupportedGPUFanDuty(&ok)) && ok && ADLX_SUCCEEDED(m3->GPUFanDuty(&i)))
            out->fan_duty = i;
    }
#undef DBL
#undef INT
    return 0;
}

// What manual tuning the driver exposes, with ranges (min|max|step) and current values.
void pc_adlx_tuning_caps(int idx, pc_kv_cb cb, void* ctx) {
    std::lock_guard<std::mutex> l(g_lock);
    IADLXGPUPtr g = gpu_at(idx);
    if (!g || !g_sys) return;
    IADLXGPUTuningServicesPtr ts;
    if (ADLX_FAILED(g_sys->GetGPUTuningServices(&ts)) || !ts) {
        kv(cb, ctx, "", "error", "GPU tuning services are not available");
        return;
    }
    adlx_bool b = false;
    ADLX_IntRange r = {};
    adlx_int v = 0;
    if (ADLX_SUCCEEDED(ts->IsAtFactory(g, &b))) kv(cb, ctx, "", "at_factory", b ? "1" : "0");
    if (ADLX_SUCCEEDED(ts->IsSupportedAutoTuning(g, &b))) kv(cb, ctx, "", "auto_tuning", b ? "1" : "0");
    if (ADLX_SUCCEEDED(ts->IsSupportedPresetTuning(g, &b))) kv(cb, ctx, "", "preset_tuning", b ? "1" : "0");

    // Core clock and voltage
    if (ADLX_SUCCEEDED(ts->IsSupportedManualGFXTuning(g, &b))) kv(cb, ctx, "gfx", "supported", b ? "1" : "0");
    if (b) {
        IADLXInterfacePtr ifc;
        if (ADLX_SUCCEEDED(ts->GetManualGFXTuning(g, &ifc))) {
            IADLXManualGraphicsTuning2Ptr t2(ifc);
            IADLXManualGraphicsTuning1Ptr t1(ifc);
            if (t2) {
                kv(cb, ctx, "gfx", "interface", "IADLXManualGraphicsTuning2");
                if (ADLX_SUCCEEDED(t2->GetGPUMinFrequencyRange(&r))) kv(cb, ctx, "gfx", "min_freq_range", range(r));
                if (ADLX_SUCCEEDED(t2->GetGPUMinFrequency(&v))) kv(cb, ctx, "gfx", "min_freq", num(v));
                if (ADLX_SUCCEEDED(t2->GetGPUMaxFrequencyRange(&r))) kv(cb, ctx, "gfx", "max_freq_range", range(r));
                if (ADLX_SUCCEEDED(t2->GetGPUMaxFrequency(&v))) kv(cb, ctx, "gfx", "max_freq", num(v));
                if (ADLX_SUCCEEDED(t2->GetGPUVoltageRange(&r))) kv(cb, ctx, "gfx", "voltage_range", range(r));
                if (ADLX_SUCCEEDED(t2->GetGPUVoltage(&v))) kv(cb, ctx, "gfx", "voltage", num(v));
                IADLXManualGraphicsTuning2_1Ptr t21(ifc);
                if (t21) {
                    if (ADLX_SUCCEEDED(t21->GetGPUMinFrequencyDefault(&v))) kv(cb, ctx, "gfx", "min_freq_default", num(v));
                    if (ADLX_SUCCEEDED(t21->GetGPUMaxFrequencyDefault(&v))) kv(cb, ctx, "gfx", "max_freq_default", num(v));
                    if (ADLX_SUCCEEDED(t21->GetGPUVoltageDefault(&v))) kv(cb, ctx, "gfx", "voltage_default", num(v));
                }
            } else if (t1) {
                kv(cb, ctx, "gfx", "interface", "IADLXManualGraphicsTuning1");
                ADLX_IntRange fr = {}, vr = {};
                if (ADLX_SUCCEEDED(t1->GetGPUTuningRanges(&fr, &vr))) {
                    kv(cb, ctx, "gfx", "state_freq_range", range(fr));
                    kv(cb, ctx, "gfx", "state_voltage_range", range(vr));
                }
            }
        }
    }

    // Power
    b = false;
    if (ADLX_SUCCEEDED(ts->IsSupportedManualPowerTuning(g, &b))) kv(cb, ctx, "power", "supported", b ? "1" : "0");
    if (b) {
        IADLXInterfacePtr ifc;
        if (ADLX_SUCCEEDED(ts->GetManualPowerTuning(g, &ifc))) {
            IADLXManualPowerTuningPtr p(ifc);
            if (p) {
                if (ADLX_SUCCEEDED(p->GetPowerLimitRange(&r))) kv(cb, ctx, "power", "power_limit_range", range(r));
                if (ADLX_SUCCEEDED(p->GetPowerLimit(&v))) kv(cb, ctx, "power", "power_limit", num(v));
                adlx_bool tdc = false;
                if (ADLX_SUCCEEDED(p->IsSupportedTDCLimit(&tdc))) kv(cb, ctx, "power", "tdc_supported", tdc ? "1" : "0");
                if (tdc) {
                    if (ADLX_SUCCEEDED(p->GetTDCLimitRange(&r))) kv(cb, ctx, "power", "tdc_limit_range", range(r));
                    if (ADLX_SUCCEEDED(p->GetTDCLimit(&v))) kv(cb, ctx, "power", "tdc_limit", num(v));
                }
                IADLXManualPowerTuning1Ptr p1;
                if (adlx_at_least(1, 4)) p1 = IADLXManualPowerTuning1Ptr(ifc);
                if (p1 && ADLX_SUCCEEDED(p1->GetPowerLimitDefault(&v))) kv(cb, ctx, "power", "power_limit_default", num(v));
                if (p1 && tdc && ADLX_SUCCEEDED(p1->GetTDCLimitDefault(&v))) kv(cb, ctx, "power", "tdc_limit_default", num(v));
            }
        }
    }

    // VRAM
    b = false;
    if (ADLX_SUCCEEDED(ts->IsSupportedManualVRAMTuning(g, &b))) kv(cb, ctx, "vram", "supported", b ? "1" : "0");
    if (b) {
        IADLXInterfacePtr ifc;
        if (ADLX_SUCCEEDED(ts->GetManualVRAMTuning(g, &ifc))) {
            IADLXManualVRAMTuning2Ptr t2(ifc);
            if (t2) {
                kv(cb, ctx, "vram", "interface", "IADLXManualVRAMTuning2");
                if (ADLX_SUCCEEDED(t2->GetMaxVRAMFrequencyRange(&r))) kv(cb, ctx, "vram", "max_freq_range", range(r));
                if (ADLX_SUCCEEDED(t2->GetMaxVRAMFrequency(&v))) kv(cb, ctx, "vram", "max_freq", num(v));
                IADLXManualVRAMTuning2_1Ptr t21(ifc);
                if (t21 && ADLX_SUCCEEDED(t21->GetMaxVRAMFrequencyDefault(&v))) kv(cb, ctx, "vram", "max_freq_default", num(v));
                adlx_bool mt = false;
                if (ADLX_SUCCEEDED(t2->IsSupportedMemoryTiming(&mt))) kv(cb, ctx, "vram", "timing_supported", mt ? "1" : "0");
                if (mt) {
                    ADLX_MEMORYTIMING_DESCRIPTION d;
                    if (ADLX_SUCCEEDED(t2->GetMemoryTimingDescription(&d))) kv(cb, ctx, "vram", "timing", num((int)d));
                    IADLXMemoryTimingDescriptionListPtr list;
                    if (ADLX_SUCCEEDED(t2->GetSupportedMemoryTimingDescriptionList(&list)) && list) {
                        std::string all;
                        for (adlx_uint k = list->Begin(); k != list->End(); ++k) {
                            IADLXMemoryTimingDescriptionPtr item;
                            if (ADLX_SUCCEEDED(list->At(k, &item)) && ADLX_SUCCEEDED(item->GetDescription(&d))) {
                                if (!all.empty()) all += ",";
                                all += num((int)d);
                            }
                        }
                        kv(cb, ctx, "vram", "timing_options", all);
                    }
                }
            } else {
                kv(cb, ctx, "vram", "interface", "IADLXManualVRAMTuning1");
            }
        }
    }

    // Fan
    b = false;
    if (ADLX_SUCCEEDED(ts->IsSupportedManualFanTuning(g, &b))) kv(cb, ctx, "fan", "supported", b ? "1" : "0");
    if (b) {
        IADLXInterfacePtr ifc;
        if (ADLX_SUCCEEDED(ts->GetManualFanTuning(g, &ifc))) {
            IADLXManualFanTuningPtr f(ifc);
            if (f) {
                ADLX_IntRange sr = {}, tr = {};
                if (ADLX_SUCCEEDED(f->GetFanTuningRanges(&sr, &tr))) {
                    kv(cb, ctx, "fan", "curve_speed_range", range(sr));
                    kv(cb, ctx, "fan", "curve_temp_range", range(tr));
                }
                IADLXManualFanTuningStateListPtr states;
                if (ADLX_SUCCEEDED(f->GetFanTuningStates(&states)) && states) {
                    std::string curve;
                    for (adlx_uint k = states->Begin(); k != states->End(); ++k) {
                        IADLXManualFanTuningStatePtr st;
                        adlx_int sp = 0, te = 0;
                        if (ADLX_SUCCEEDED(states->At(k, &st)) && ADLX_SUCCEEDED(st->GetFanSpeed(&sp)) &&
                            ADLX_SUCCEEDED(st->GetTemperature(&te))) {
                            if (!curve.empty()) curve += ",";
                            curve += num(te) + ":" + num(sp);
                        }
                    }
                    kv(cb, ctx, "fan", "curve", curve);
                }
                adlx_bool zs = false, zr = false;
                if (ADLX_SUCCEEDED(f->IsSupportedZeroRPM(&zs))) kv(cb, ctx, "fan", "zero_rpm_supported", zs ? "1" : "0");
                if (zs && ADLX_SUCCEEDED(f->GetZeroRPMState(&zr))) kv(cb, ctx, "fan", "zero_rpm", zr ? "1" : "0");
                adlx_bool sup = false;
                if (ADLX_SUCCEEDED(f->IsSupportedMinAcousticLimit(&sup)) && sup) {
                    if (ADLX_SUCCEEDED(f->GetMinAcousticLimitRange(&r))) kv(cb, ctx, "fan", "min_acoustic_range", range(r));
                    if (ADLX_SUCCEEDED(f->GetMinAcousticLimit(&v))) kv(cb, ctx, "fan", "min_acoustic", num(v));
                }
                sup = false;
                if (ADLX_SUCCEEDED(f->IsSupportedMinFanSpeed(&sup)) && sup) {
                    if (ADLX_SUCCEEDED(f->GetMinFanSpeedRange(&r))) kv(cb, ctx, "fan", "min_speed_range", range(r));
                    if (ADLX_SUCCEEDED(f->GetMinFanSpeed(&v))) kv(cb, ctx, "fan", "min_speed", num(v));
                }
                sup = false;
                if (ADLX_SUCCEEDED(f->IsSupportedTargetFanSpeed(&sup)) && sup) {
                    if (ADLX_SUCCEEDED(f->GetTargetFanSpeedRange(&r))) kv(cb, ctx, "fan", "target_speed_range", range(r));
                    if (ADLX_SUCCEEDED(f->GetTargetFanSpeed(&v))) kv(cb, ctx, "fan", "target_speed", num(v));
                }
            }
        }
    }

    // Smart Access Memory (AMD's name for Resizable BAR)
    IADLXGPUTuningServices1Ptr ts1;
    if (adlx_at_least(1, 2)) ts1 = IADLXGPUTuningServices1Ptr(ts);
    if (ts1) {
        IADLXSmartAccessMemoryPtr sam;
        if (ADLX_SUCCEEDED(ts1->GetSmartAccessMemory(g, &sam)) && sam) {
            adlx_bool sup = false, en = false;
            if (ADLX_SUCCEEDED(sam->IsSupported(&sup))) kv(cb, ctx, "sam", "supported", sup ? "1" : "0");
            if (sup && ADLX_SUCCEEDED(sam->IsEnabled(&en))) kv(cb, ctx, "sam", "enabled", en ? "1" : "0");
        }
    }
}

// Displays connected to AMD GPUs. Section = display index as text.
void pc_adlx_displays(pc_kv_cb cb, void* ctx) {
    std::lock_guard<std::mutex> l(g_lock);
    if (!g_sys) return;
    IADLXDisplayServicesPtr ds;
    IADLXDisplayListPtr list;
    if (ADLX_FAILED(g_sys->GetDisplaysServices(&ds)) || ADLX_FAILED(ds->GetDisplays(&list)) || !list) return;
    int n = 0;
    for (adlx_uint k = list->Begin(); k != list->End(); ++k, ++n) {
        IADLXDisplayPtr d;
        if (ADLX_FAILED(list->At(k, &d))) continue;
        std::string sec = std::to_string(n);
        const char* p = nullptr;
        adlx_int w = 0, h = 0;
        adlx_double hz = 0;
        adlx_uint pc = 0;
        if (ADLX_SUCCEEDED(d->Name(&p))) kv(cb, ctx, sec.c_str(), "name", s(p));
        ADLX_DISPLAY_CONNECTOR_TYPE ct;
        if (ADLX_SUCCEEDED(d->ConnectorType(&ct))) kv(cb, ctx, sec.c_str(), "connector", num((int)ct));
        if (ADLX_SUCCEEDED(d->NativeResolution(&w, &h))) kv(cb, ctx, sec.c_str(), "native", num(w) + "x" + num(h));
        if (ADLX_SUCCEEDED(d->RefreshRate(&hz))) {
            char b[32];
            snprintf(b, sizeof b, "%.2f", hz);
            kv(cb, ctx, sec.c_str(), "refresh", b);
        }
        if (ADLX_SUCCEEDED(d->PixelClock(&pc))) kv(cb, ctx, sec.c_str(), "pixel_clock", num(pc));
        IADLXGPUPtr g;
        if (ADLX_SUCCEEDED(d->GetGPU(&g)) && g && ADLX_SUCCEEDED(g->Name(&p))) kv(cb, ctx, sec.c_str(), "gpu", s(p));
        IADLXDisplayFreeSyncPtr fs;
        if (ADLX_SUCCEEDED(ds->GetFreeSync(d, &fs)) && fs) {
            adlx_bool sup = false, en = false;
            if (ADLX_SUCCEEDED(fs->IsSupported(&sup))) kv(cb, ctx, sec.c_str(), "freesync_supported", sup ? "1" : "0");
            if (sup && ADLX_SUCCEEDED(fs->IsEnabled(&en))) kv(cb, ctx, sec.c_str(), "freesync_enabled", en ? "1" : "0");
        }
        IADLXDisplayColorDepthPtr cd;
        if (ADLX_SUCCEEDED(ds->GetColorDepth(d, &cd)) && cd) {
            ADLX_COLOR_DEPTH c;
            if (ADLX_SUCCEEDED(cd->GetValue(&c))) kv(cb, ctx, sec.c_str(), "color_depth", num((int)c));
        }
        adlx_uint mid = 0;
        if (ADLX_SUCCEEDED(d->ManufacturerID(&mid))) kv(cb, ctx, sec.c_str(), "manufacturer_id", num((int)mid));
        adlx_size uid = 0;
        if (ADLX_SUCCEEDED(d->UniqueId(&uid))) kv(cb, ctx, sec.c_str(), "unique_id", std::to_string((unsigned long long)uid));
        ADLX_DISPLAY_SCAN_TYPE st;
        if (ADLX_SUCCEEDED(d->ScanType(&st))) kv(cb, ctx, sec.c_str(), "scan", num((int)st));
        IADLXDisplayPixelFormatPtr pf;
        if (ADLX_SUCCEEDED(ds->GetPixelFormat(d, &pf)) && pf) {
            adlx_bool sup = false;
            ADLX_PIXEL_FORMAT v;
            if (ADLX_SUCCEEDED(pf->IsSupported(&sup)) && sup && ADLX_SUCCEEDED(pf->GetValue(&v)))
                kv(cb, ctx, sec.c_str(), "pixel_format", num((int)v));
        }
        IADLXDisplayHDCPPtr hdcp;
        if (ADLX_SUCCEEDED(ds->GetHDCP(d, &hdcp)) && hdcp) {
            adlx_bool sup = false, en = false;
            if (ADLX_SUCCEEDED(hdcp->IsSupported(&sup))) kv(cb, ctx, sec.c_str(), "hdcp_supported", sup ? "1" : "0");
            if (sup && ADLX_SUCCEEDED(hdcp->IsEnabled(&en))) kv(cb, ctx, sec.c_str(), "hdcp_enabled", en ? "1" : "0");
        }
        IADLXDisplayGPUScalingPtr gs;
        if (ADLX_SUCCEEDED(ds->GetGPUScaling(d, &gs)) && gs) {
            adlx_bool sup = false, en = false;
            if (ADLX_SUCCEEDED(gs->IsSupported(&sup)) && sup && ADLX_SUCCEEDED(gs->IsEnabled(&en)))
                kv(cb, ctx, sec.c_str(), "gpu_scaling", en ? "1" : "0");
        }
        IADLXDisplayIntegerScalingPtr is;
        if (ADLX_SUCCEEDED(ds->GetIntegerScaling(d, &is)) && is) {
            adlx_bool sup = false, en = false;
            if (ADLX_SUCCEEDED(is->IsSupported(&sup)) && sup && ADLX_SUCCEEDED(is->IsEnabled(&en)))
                kv(cb, ctx, sec.c_str(), "integer_scaling", en ? "1" : "0");
        }
        IADLXDisplayVSRPtr vsr;
        if (ADLX_SUCCEEDED(ds->GetVirtualSuperResolution(d, &vsr)) && vsr) {
            adlx_bool sup = false, en = false;
            if (ADLX_SUCCEEDED(vsr->IsSupported(&sup)) && sup && ADLX_SUCCEEDED(vsr->IsEnabled(&en)))
                kv(cb, ctx, sec.c_str(), "vsr", en ? "1" : "0");
        }
        // The real DisplayPort link (rate per lane and lane count): Windows does not report it.
        IADLXDisplayServices2Ptr ds2;
        if (adlx_at_least(1, 2)) ds2 = IADLXDisplayServices2Ptr(ds);
        IADLXDisplayConnectivityExperiencePtr ce;
        if (ds2 && ADLX_SUCCEEDED(ds2->GetDisplayConnectivityExperience(d, &ce)) && ce) {
            adlx_bool sup = false;
            if (ADLX_SUCCEEDED(ce->IsSupportedDPLink(&sup)) && sup) {
                ADLX_DP_LINK_RATE r;
                adlx_uint lanes = 0, total = 0;
                if (ADLX_SUCCEEDED(ce->GetDPLinkRate(&r))) kv(cb, ctx, sec.c_str(), "dp_link_rate", num((int)r));
                if (ADLX_SUCCEEDED(ce->GetNumberOfActiveLanes(&lanes))) kv(cb, ctx, sec.c_str(), "dp_lanes", num((int)lanes));
                if (ADLX_SUCCEEDED(ce->GetNumberOfTotalLanes(&total))) kv(cb, ctx, sec.c_str(), "dp_lanes_total", num((int)total));
            }
        }
    }
}

}  // extern "C"

// ---------------------------------------------------------------------------------------------
// Writing. Values arrive already clamped by the Rust side; this checks them again against the
// ranges the driver reports right now and refuses the whole request if any is outside, so
// nothing is half-applied because of a bad value.

struct PcTuneSet {
    int has_max_freq, max_freq;
    int has_min_freq, min_freq;
    int has_voltage, voltage;
    int has_power, power;
    int has_tdc, tdc;
    int has_vram_freq, vram_freq;
    int has_vram_timing, vram_timing;
    int fan_points;  // 0 = leave the fan curve alone
    int fan_temp[8], fan_speed[8];
    int has_zero_rpm, zero_rpm;
};

static bool in_range(const ADLX_IntRange& r, int v) {
    if (v < r.minValue || v > r.maxValue) return false;
    return r.step <= 1 || (v - r.minValue) % r.step == 0;
}

static int fail(char* msg, int len, int code, const char* fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(msg, len, fmt, ap);
    va_end(ap);
    return code ? code : -1;
}

static const char* result_name(ADLX_RESULT r) {
    switch (r) {
        case ADLX_FAIL: return "failed";
        case ADLX_INVALID_ARGS: return "invalid value";
        case ADLX_NOT_SUPPORTED: return "not supported";
        case ADLX_PENDING_OPERATION: return "another change is in progress";
        case ADLX_GPU_INACTIVE: return "GPU inactive";
        case ADLX_GPU_IN_USE: return "GPU in use";
        case ADLX_TIMEOUT_OPERATION: return "timed out";
        case ADLX_RESET_NEEDED: return "auto tuning in AMD Software is on: reset to stock first";
        default: return "error";
    }
}

extern "C" {

// Back to factory settings: clocks, voltage, power, VRAM and fan. 0 on success.
int pc_adlx_tuning_reset(int idx, char* msg, int len) {
    std::lock_guard<std::mutex> l(g_lock);
    IADLXGPUPtr g = gpu_at(idx);
    IADLXGPUTuningServicesPtr ts;
    if (!g || !g_sys || ADLX_FAILED(g_sys->GetGPUTuningServices(&ts)) || !ts) return fail(msg, len, -1, "GPU tuning services are not available");
    ADLX_RESULT r = ts->ResetToFactory(g);
    if (ADLX_FAILED(r)) return fail(msg, len, (int)r, "Reset to factory settings: %s (ADLX %d)", result_name(r), (int)r);
    return 0;
}

// Applies manual tuning. With reset_first the GPU goes to factory settings before the new
// values, so whatever the request leaves out is stock. If any write fails the GPU is reset
// to factory settings again and the error says which value failed.
int pc_adlx_tuning_apply(int idx, const PcTuneSet* t, int reset_first, char* msg, int len) {
    std::lock_guard<std::mutex> l(g_lock);
    IADLXGPUPtr g = gpu_at(idx);
    IADLXGPUTuningServicesPtr ts;
    if (!g || !g_sys || ADLX_FAILED(g_sys->GetGPUTuningServices(&ts)) || !ts) return fail(msg, len, -1, "GPU tuning services are not available");
    adlx_bool sup = false;
    ADLX_IntRange r = {};

    // 1. Get the interfaces and check every value before touching anything.
    IADLXManualGraphicsTuning2Ptr gfx;
    if (t->has_max_freq || t->has_min_freq || t->has_voltage) {
        IADLXInterfacePtr ifc;
        if (ADLX_FAILED(ts->IsSupportedManualGFXTuning(g, &sup)) || !sup || ADLX_FAILED(ts->GetManualGFXTuning(g, &ifc)))
            return fail(msg, len, -1, "Core clock and voltage tuning is not supported");
        gfx = IADLXManualGraphicsTuning2Ptr(ifc);
        if (!gfx) return fail(msg, len, -1, "This GPU uses an older tuning interface that PC Info does not write");
        if (t->has_max_freq && (ADLX_FAILED(gfx->GetGPUMaxFrequencyRange(&r)) || !in_range(r, t->max_freq)))
            return fail(msg, len, -1, "Max core clock %d is outside the driver's range %d..%d", t->max_freq, r.minValue, r.maxValue);
        if (t->has_min_freq && (ADLX_FAILED(gfx->GetGPUMinFrequencyRange(&r)) || !in_range(r, t->min_freq)))
            return fail(msg, len, -1, "Min core clock %d is outside the driver's range %d..%d", t->min_freq, r.minValue, r.maxValue);
        if (t->has_voltage && (ADLX_FAILED(gfx->GetGPUVoltageRange(&r)) || !in_range(r, t->voltage)))
            return fail(msg, len, -1, "Voltage %d is outside the driver's range %d..%d", t->voltage, r.minValue, r.maxValue);
    }
    IADLXManualPowerTuningPtr pwr;
    if (t->has_power || t->has_tdc) {
        IADLXInterfacePtr ifc;
        if (ADLX_FAILED(ts->IsSupportedManualPowerTuning(g, &sup)) || !sup || ADLX_FAILED(ts->GetManualPowerTuning(g, &ifc)))
            return fail(msg, len, -1, "Power tuning is not supported");
        pwr = IADLXManualPowerTuningPtr(ifc);
        if (!pwr) return fail(msg, len, -1, "Power tuning is not supported");
        if (t->has_power && (ADLX_FAILED(pwr->GetPowerLimitRange(&r)) || !in_range(r, t->power)))
            return fail(msg, len, -1, "Power limit %d is outside the driver's range %d..%d", t->power, r.minValue, r.maxValue);
        adlx_bool tdc = false;
        if (t->has_tdc && (ADLX_FAILED(pwr->IsSupportedTDCLimit(&tdc)) || !tdc || ADLX_FAILED(pwr->GetTDCLimitRange(&r)) || !in_range(r, t->tdc)))
            return fail(msg, len, -1, "TDC limit %d is not supported or outside the driver's range", t->tdc);
    }
    IADLXManualVRAMTuning2Ptr vram;
    if (t->has_vram_freq || t->has_vram_timing) {
        IADLXInterfacePtr ifc;
        if (ADLX_FAILED(ts->IsSupportedManualVRAMTuning(g, &sup)) || !sup || ADLX_FAILED(ts->GetManualVRAMTuning(g, &ifc)))
            return fail(msg, len, -1, "VRAM tuning is not supported");
        vram = IADLXManualVRAMTuning2Ptr(ifc);
        if (!vram) return fail(msg, len, -1, "This GPU uses an older VRAM tuning interface that PC Info does not write");
        if (t->has_vram_freq && (ADLX_FAILED(vram->GetMaxVRAMFrequencyRange(&r)) || !in_range(r, t->vram_freq)))
            return fail(msg, len, -1, "VRAM clock %d is outside the driver's range %d..%d", t->vram_freq, r.minValue, r.maxValue);
        if (t->has_vram_timing) {
            adlx_bool mt = false;
            bool listed = false;
            IADLXMemoryTimingDescriptionListPtr list;
            if (ADLX_SUCCEEDED(vram->IsSupportedMemoryTiming(&mt)) && mt && ADLX_SUCCEEDED(vram->GetSupportedMemoryTimingDescriptionList(&list)) && list) {
                for (adlx_uint k = list->Begin(); k != list->End(); ++k) {
                    IADLXMemoryTimingDescriptionPtr item;
                    ADLX_MEMORYTIMING_DESCRIPTION d;
                    if (ADLX_SUCCEEDED(list->At(k, &item)) && ADLX_SUCCEEDED(item->GetDescription(&d)) && (int)d == t->vram_timing) listed = true;
                }
            }
            if (!listed) return fail(msg, len, -1, "VRAM timing level %d is not offered by the driver", t->vram_timing);
        }
    }
    IADLXManualFanTuningPtr fan;
    if (t->fan_points > 0 || t->has_zero_rpm) {
        IADLXInterfacePtr ifc;
        if (ADLX_FAILED(ts->IsSupportedManualFanTuning(g, &sup)) || !sup || ADLX_FAILED(ts->GetManualFanTuning(g, &ifc)))
            return fail(msg, len, -1, "Fan tuning is not supported");
        fan = IADLXManualFanTuningPtr(ifc);
        if (!fan) return fail(msg, len, -1, "Fan tuning is not supported");
        if (t->has_zero_rpm) {
            adlx_bool zs = false;
            if (ADLX_FAILED(fan->IsSupportedZeroRPM(&zs)) || !zs) return fail(msg, len, -1, "Zero RPM is not supported");
        }
        if (t->fan_points > 0) {
            ADLX_IntRange sr = {}, tr = {};
            if (ADLX_FAILED(fan->GetFanTuningRanges(&sr, &tr))) return fail(msg, len, -1, "Could not read the fan curve ranges");
            for (int k = 0; k < t->fan_points && k < 8; ++k) {
                if (!in_range(sr, t->fan_speed[k]) || !in_range(tr, t->fan_temp[k]))
                    return fail(msg, len, -1, "Fan point %d (%d C, %d %%) is outside the driver's range", k + 1, t->fan_temp[k], t->fan_speed[k]);
            }
        }
    }

    // The fan curve is built and validated by the driver before anything changes too.
    IADLXManualFanTuningStateListPtr states;
    if (fan && t->fan_points > 0) {
        if (ADLX_FAILED(fan->GetFanTuningStates(&states)) || !states) return fail(msg, len, -1, "Could not read the fan curve");
        if ((int)states->Size() != t->fan_points)
            return fail(msg, len, -1, "The driver's fan curve has %d points, the preset %d", (int)states->Size(), t->fan_points);
        int k = 0;
        for (adlx_uint i = states->Begin(); i != states->End(); ++i, ++k) {
            IADLXManualFanTuningStatePtr st;
            if (ADLX_FAILED(states->At(i, &st)) || ADLX_FAILED(st->SetTemperature(t->fan_temp[k])) || ADLX_FAILED(st->SetFanSpeed(t->fan_speed[k])))
                return fail(msg, len, -1, "Could not prepare fan point %d", k + 1);
        }
        adlx_int bad = -1;
        if (ADLX_FAILED(fan->IsValidFanTuningStates(states, &bad)) || bad != -1)
            return fail(msg, len, -1, "The driver rejects fan point %d", bad + 1);
    }

    // 2. Write.
    ADLX_RESULT res = ADLX_OK;
    if (reset_first) {
        res = ts->ResetToFactory(g);
        if (ADLX_FAILED(res)) return fail(msg, len, (int)res, "Reset to factory settings before applying: %s (ADLX %d)", result_name(res), (int)res);
    }
    const char* what = nullptr;
#define WRITE(cond, call, name) \
    if (!what && (cond)) { res = (call); if (ADLX_FAILED(res)) what = name; }
    WRITE(pwr && t->has_power, pwr->SetPowerLimit(t->power), "power limit")
    WRITE(pwr && t->has_tdc, pwr->SetTDCLimit(t->tdc), "TDC limit")
    WRITE(gfx && t->has_voltage, gfx->SetGPUVoltage(t->voltage), "voltage")
    WRITE(gfx && t->has_min_freq, gfx->SetGPUMinFrequency(t->min_freq), "min core clock")
    WRITE(gfx && t->has_max_freq, gfx->SetGPUMaxFrequency(t->max_freq), "max core clock")
    WRITE(vram && t->has_vram_freq, vram->SetMaxVRAMFrequency(t->vram_freq), "VRAM clock")
    WRITE(vram && t->has_vram_timing, vram->SetMemoryTimingDescription((ADLX_MEMORYTIMING_DESCRIPTION)t->vram_timing), "VRAM timing")
    WRITE(fan && states, fan->SetFanTuningStates(states), "fan curve")
    WRITE(fan && t->has_zero_rpm, fan->SetZeroRPMState(t->zero_rpm != 0), "zero RPM")
#undef WRITE
    if (what) {
        ADLX_RESULT back = ts->ResetToFactory(g);
        return fail(msg, len, (int)res, "Setting the %s failed: %s (ADLX %d). %s", what, result_name(res), (int)res,
                    ADLX_SUCCEEDED(back) ? "The GPU was reset to factory settings." : "Resetting to factory settings failed too.");
    }
    return 0;
}

}  // extern "C"

#include "adlx_settings.h"
