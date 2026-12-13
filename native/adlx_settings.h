// AMD Software's settings (graphics, video, display) as one flat list. Included at the end of
// adlx_shim.cpp. Every setting is described once in visit_gpu / visit_display; the same
// description is used to list it and to write it, so a write is always checked against what
// the driver offers at that moment.
//
// Interfaces that are not part of the first ADLX are used only from the driver version they
// were seen working on (see adlx_at_least).

#include <cstring>
#include <vector>

#include "I3DSettings.h"
#include "I3DSettings1.h"
#include "I3DSettings2.h"
#include "I3DSettings3.h"
#include "IDisplays3.h"
#include "IMultiMedia.h"

struct PcSetting {
    char dev[32];       // "" = the GPU, else the display's unique id
    char dev_name[64];  // the display's name
    char id[32];
    int kind;  // 0 = on/off, 1 = number, 2 = one of `options`
    int value;
    int min, max, step;
    int count;
    int options[12];
};

static bool new_adlx() { return adlx_at_least(1, 5, 0, 124); }

// Lists all settings, or writes one.
struct Visitor {
    std::vector<PcSetting>* list = nullptr;
    const char* want_dev = "";
    const char* want = "";
    int value = 0;
    bool found = false;
    ADLX_RESULT res = ADLX_OK;
    std::string refused;
    char dev[32] = "";
    char dev_name[64] = "";

    bool skip(const char* id) const { return !list && (found || strcmp(id, want) != 0 || strcmp(dev, want_dev) != 0); }

    void add(const char* id, int kind, int v, const ADLX_IntRange& r, std::initializer_list<int> options) {
        PcSetting p = {};
        snprintf(p.dev, sizeof p.dev, "%s", dev);
        snprintf(p.dev_name, sizeof p.dev_name, "%s", dev_name);
        snprintf(p.id, sizeof p.id, "%s", id);
        p.kind = kind;
        p.value = v;
        p.min = r.minValue;
        p.max = r.maxValue;
        p.step = r.step;
        for (int o : options)
            if (p.count < 12) p.options[p.count++] = o;
        list->push_back(p);
    }

    template <class G, class S>
    void toggle(const char* id, G get, S set) {
        if (skip(id)) return;
        adlx_bool on = false;
        if (ADLX_FAILED(get(&on))) return;
        if (list) return add(id, 0, on ? 1 : 0, {0, 1, 1}, {});
        found = true;
        if (value != 0 && value != 1) refused = "an on/off setting takes 0 or 1";
        else res = set((adlx_bool)(value != 0));
    }

    template <class R, class G, class S>
    void number(const char* id, R range, G get, S set) {
        if (skip(id)) return;
        ADLX_IntRange r = {};
        adlx_int v = 0;
        if (ADLX_FAILED(range(&r)) || ADLX_FAILED(get(&v)) || r.maxValue <= r.minValue) return;
        if (list) return add(id, 1, v, r, {});
        found = true;
        if (!in_range(r, value)) refused = "outside the driver's range " + std::to_string(r.minValue) + ".." + std::to_string(r.maxValue);
        else res = set((adlx_int)value);
    }

    template <class E, class G, class S>
    void choice(const char* id, const std::vector<int>& options, G get, S set) {
        if (skip(id) || options.empty()) return;
        E v = {};
        if (ADLX_FAILED(get(&v))) return;
        if (list) {
            add(id, 2, (int)v, {0, 0, 0}, {});
            PcSetting& p = list->back();
            for (int o : options)
                if (p.count < 12) p.options[p.count++] = o;
            return;
        }
        found = true;
        bool offered = false;
        for (int o : options) offered |= o == value;
        if (!offered) refused = "not offered by the driver";
        else res = set((E)value);
    }
};

// The interface is there and says the GPU / display supports the feature.
template <class P>
static bool usable(ADLX_RESULT r, P& p) {
    adlx_bool sup = false;
    return ADLX_SUCCEEDED(r) && p && ADLX_SUCCEEDED(p->IsSupported(&sup)) && sup;
}

#define GET(p, fn) [&](auto* v) { return p->fn(v); }
#define SET(p, fn) [&](auto v) { return p->fn(v); }
#define TOGGLE(id, p) v.toggle(id, GET(p, IsEnabled), SET(p, SetEnabled))

static void visit_gpu(Visitor& v, IADLXGPU* g) {
    v.dev[0] = v.dev_name[0] = 0;
    IADLX3DSettingsServicesPtr s3;
    if (ADLX_SUCCEEDED(g_sys->Get3DSettingsServices(&s3)) && s3) {
        IADLX3DAntiLagPtr lag;
        if (usable(s3->GetAntiLag(g, &lag), lag)) {
            TOGGLE("antilag", lag);
            IADLX3DAntiLag1Ptr lag1;
            if (new_adlx()) lag1 = IADLX3DAntiLag1Ptr(lag);
            if (lag1) v.choice<ADLX_ANTILAG_STATE>("antilag.mode", {0, 1}, GET(lag1, GetLevel), SET(lag1, SetLevel));
        }
        IADLX3DChillPtr chill;
        if (usable(s3->GetChill(g, &chill), chill)) {
            TOGGLE("chill", chill);
            v.number("chill.min", GET(chill, GetFPSRange), GET(chill, GetMinFPS), SET(chill, SetMinFPS));
            v.number("chill.max", GET(chill, GetFPSRange), GET(chill, GetMaxFPS), SET(chill, SetMaxFPS));
        }
        IADLX3DBoostPtr boost;
        if (usable(s3->GetBoost(g, &boost), boost)) {
            TOGGLE("boost", boost);
            v.number("boost.res", GET(boost, GetResolutionRange), GET(boost, GetResolution), SET(boost, SetResolution));
        }
        IADLX3DImageSharpeningPtr ris;
        if (usable(s3->GetImageSharpening(g, &ris), ris)) {
            TOGGLE("sharpen", ris);
            v.number("sharpen.level", GET(ris, GetSharpnessRange), GET(ris, GetSharpness), SET(ris, SetSharpness));
        }
        IADLX3DEnhancedSyncPtr es;
        if (usable(s3->GetEnhancedSync(g, &es), es)) TOGGLE("enhanced_sync", es);
        IADLX3DWaitForVerticalRefreshPtr vs;
        if (usable(s3->GetWaitForVerticalRefresh(g, &vs), vs))
            v.choice<ADLX_WAIT_FOR_VERTICAL_REFRESH_MODE>("vsync", {0, 1, 2, 3}, GET(vs, GetMode), SET(vs, SetMode));
        IADLX3DFrameRateTargetControlPtr frtc;
        if (usable(s3->GetFrameRateTargetControl(g, &frtc), frtc)) {
            TOGGLE("fps_limit", frtc);
            v.number("fps_limit.fps", GET(frtc, GetFPSRange), GET(frtc, GetFPS), SET(frtc, SetFPS));
        }
        IADLX3DAntiAliasingPtr aa;
        if (usable(s3->GetAntiAliasing(g, &aa), aa)) {
            v.choice<ADLX_ANTI_ALIASING_MODE>("aa.mode", {0, 1, 2}, GET(aa, GetMode), SET(aa, SetMode));
            v.choice<ADLX_ANTI_ALIASING_LEVEL>("aa.level", {2, 3, 4, 5, 8, 9}, GET(aa, GetLevel), SET(aa, SetLevel));
            v.choice<ADLX_ANTI_ALIASING_METHOD>("aa.method", {0, 1, 2}, GET(aa, GetMethod), SET(aa, SetMethod));
        }
        IADLX3DMorphologicalAntiAliasingPtr mlaa;
        if (usable(s3->GetMorphologicalAntiAliasing(g, &mlaa), mlaa)) TOGGLE("mlaa", mlaa);
        IADLX3DAnisotropicFilteringPtr af;
        if (usable(s3->GetAnisotropicFiltering(g, &af), af)) {
            TOGGLE("af", af);
            v.choice<ADLX_ANISOTROPIC_FILTERING_LEVEL>("af.level", {2, 4, 8, 16}, GET(af, GetLevel), SET(af, SetLevel));
        }
        IADLX3DTessellationPtr tess;
        if (usable(s3->GetTessellation(g, &tess), tess)) {
            v.choice<ADLX_TESSELLATION_MODE>("tess.mode", {0, 1, 2}, GET(tess, GetMode), SET(tess, SetMode));
            v.choice<ADLX_TESSELLATION_LEVEL>("tess.level", {1, 2, 4, 6, 8, 16, 32, 64}, GET(tess, GetLevel), SET(tess, SetLevel));
        }
        IADLX3DRadeonSuperResolutionPtr rsr;
        if (usable(s3->GetRadeonSuperResolution(&rsr), rsr)) {
            TOGGLE("rsr", rsr);
            v.number("rsr.sharp", GET(rsr, GetSharpnessRange), GET(rsr, GetSharpness), SET(rsr, SetSharpness));
        }
        if (new_adlx()) {
            IADLX3DSettingsServices1Ptr s31(s3);
            IADLX3DAMDFluidMotionFramesPtr afmf;
            if (s31 && usable(s31->GetAMDFluidMotionFrames(&afmf), afmf)) {
                TOGGLE("afmf", afmf);
                IADLX3DAMDFluidMotionFrames1Ptr a1(afmf);
                if (a1) {
                    adlx_bool alg = false;
                    if (ADLX_SUCCEEDED(a1->IsSupportedAlgorithm(&alg)) && alg)
                        v.choice<ADLX_AFMF_ALGORITHM>("afmf.algorithm", {0, 1, 2}, GET(a1, GetAlgorithm), SET(a1, SetAlgorithm));
                    v.choice<ADLX_AFMF_SEARCH_MODE_TYPE>("afmf.search", {0, 1, 2}, GET(a1, GetSearchMode), SET(a1, SetSearchMode));
                    v.choice<ADLX_AFMF_PERFORMANCE_MODE_TYPE>("afmf.performance", {0, 1, 2}, GET(a1, GetPerformanceMode), SET(a1, SetPerformanceMode));
                    v.choice<ADLX_AFMF_FAST_MOTION_RESP>("afmf.fast_motion", {0, 1}, GET(a1, GetFastMotionResponse), SET(a1, SetFastMotionResponse));
                }
            }
            IADLX3DSettingsServices2Ptr s32(s3);
            IADLX3DImageSharpenDesktopPtr desk;
            if (s32 && usable(s32->GetImageSharpenDesktop(g, &desk), desk)) TOGGLE("desktop_sharpen", desk);
            IADLX3DSettingsServices3Ptr s33(s3);
            if (s33) {
                IADLX3DFidelityFXSuperResolutionPtr fsr;
                if (usable(s33->GetFidelityFXSuperResolution(g, &fsr), fsr)) TOGGLE("fsr", fsr);
                IADLX3DFidelityFXFrameGenUpgradePtr fg;
                if (usable(s33->GetFidelityFXFrameGenUpgrade(g, &fg), fg)) {
                    TOGGLE("fsr_framegen", fg);
                    std::vector<int> ratios;
                    IADLX3DFidelityFXFrameGenUpgradeRatioOptionListPtr l;
                    if (ADLX_SUCCEEDED(fg->GetAvailableRatios(&l)) && l) {
                        for (adlx_uint k = l->Begin(); k != l->End(); ++k) {
                            IADLX3DFidelityFXFrameGenUpgradeRatioOptionPtr o;
                            ADLX_FFX_FRAME_GEN_RATIO x;
                            if (ADLX_SUCCEEDED(l->At(k, &o)) && o && ADLX_SUCCEEDED(o->Ratio(&x)) && x > 0) ratios.push_back((int)x);
                        }
                    }
                    v.choice<ADLX_FFX_FRAME_GEN_RATIO>("fsr_framegen.ratio", ratios, GET(fg, GetRatio), SET(fg, SetRatio));
                }
            }
        }
    }
    if (new_adlx()) {
        IADLXSystem2Ptr sys2(g_sys);
        IADLXMultimediaServicesPtr mm;
        if (sys2 && ADLX_SUCCEEDED(sys2->GetMultimediaServices(&mm)) && mm) {
            IADLXVideoUpscalePtr up;
            if (usable(mm->GetVideoUpscale(g, &up), up)) {
                TOGGLE("video_upscale", up);
                v.number("video_upscale.sharp", GET(up, GetSharpnessRange), GET(up, GetSharpness), SET(up, SetSharpness));
            }
            IADLXVideoSuperResolutionPtr sr;
            if (usable(mm->GetVideoSuperResolution(g, &sr), sr)) TOGGLE("video_sr", sr);
        }
    }
}

static void visit_display(Visitor& v, IADLXDisplayServices* ds, IADLXDisplay* d) {
    adlx_size uid = 0;
    const char* name = nullptr;
    if (ADLX_FAILED(d->UniqueId(&uid))) return;
    snprintf(v.dev, sizeof v.dev, "%llx", (unsigned long long)uid);
    snprintf(v.dev_name, sizeof v.dev_name, "%s", ADLX_SUCCEEDED(d->Name(&name)) && name ? name : "Display");

    IADLXDisplayFreeSyncPtr fs;
    if (usable(ds->GetFreeSync(d, &fs), fs)) TOGGLE("freesync", fs);
    if (new_adlx()) {
        IADLXDisplayServices3Ptr ds3(ds);
        if (ds3) {
            IADLXDisplayFreeSyncColorAccuracyPtr ca;
            if (usable(ds3->GetFreeSyncColorAccuracy(d, &ca), ca)) TOGGLE("freesync_color", ca);
            IADLXDisplayDynamicRefreshRateControlPtr drr;
            if (usable(ds3->GetDynamicRefreshRateControl(d, &drr), drr)) TOGGLE("drr", drr);
        }
    }
    IADLXDisplayVSRPtr vsr;
    if (usable(ds->GetVirtualSuperResolution(d, &vsr), vsr)) TOGGLE("vsr", vsr);
    IADLXDisplayGPUScalingPtr gs;
    if (usable(ds->GetGPUScaling(d, &gs), gs)) TOGGLE("gpu_scaling", gs);
    IADLXDisplayScalingModePtr sm;
    if (usable(ds->GetScalingMode(d, &sm), sm)) v.choice<ADLX_SCALE_MODE>("scaling_mode", {0, 1, 2}, GET(sm, GetMode), SET(sm, SetMode));
    IADLXDisplayIntegerScalingPtr is;
    if (usable(ds->GetIntegerScaling(d, &is), is)) TOGGLE("integer_scaling", is);
    IADLXDisplayColorDepthPtr cd;
    if (usable(ds->GetColorDepth(d, &cd), cd)) {
        std::vector<int> o;
        for (int k = 1; k <= 6; ++k) {
            adlx_bool b = false;
            if (ADLX_SUCCEEDED(cd->IsSupportedColorDepth((ADLX_COLOR_DEPTH)k, &b)) && b) o.push_back(k);
        }
        v.choice<ADLX_COLOR_DEPTH>("color_depth", o, GET(cd, GetValue), SET(cd, SetValue));
    }
    IADLXDisplayPixelFormatPtr pf;
    if (usable(ds->GetPixelFormat(d, &pf), pf)) {
        std::vector<int> o;
        for (int k = 1; k <= 5; ++k) {
            adlx_bool b = false;
            if (ADLX_SUCCEEDED(pf->IsSupportedPixelFormat((ADLX_PIXEL_FORMAT)k, &b)) && b) o.push_back(k);
        }
        v.choice<ADLX_PIXEL_FORMAT>("pixel_format", o, GET(pf, GetValue), SET(pf, SetValue));
    }
    IADLXDisplayHDCPPtr hdcp;
    if (usable(ds->GetHDCP(d, &hdcp), hdcp)) TOGGLE("hdcp", hdcp);
    IADLXDisplayCustomColorPtr cc;
    if (ADLX_SUCCEEDED(ds->GetCustomColor(d, &cc)) && cc) {
        adlx_bool b = false;
#define COLOR(id, N) \
    if (ADLX_SUCCEEDED(cc->Is##N##Supported(&b)) && b) v.number(id, GET(cc, Get##N##Range), GET(cc, Get##N), SET(cc, Set##N));
        COLOR("hue", Hue)
        COLOR("saturation", Saturation)
        COLOR("brightness", Brightness)
        COLOR("contrast", Contrast)
        COLOR("temperature", Temperature)
#undef COLOR
    }
    IADLXDisplayVariBrightPtr vb;
    if (usable(ds->GetVariBright(d, &vb), vb)) {
        TOGGLE("varibright", vb);
        auto get = [&](int* out) {
            adlx_bool b[5] = {};
            vb->IsCurrentMaximizeBrightness(&b[0]);
            vb->IsCurrentOptimizeBrightness(&b[1]);
            vb->IsCurrentBalanced(&b[2]);
            vb->IsCurrentOptimizeBattery(&b[3]);
            vb->IsCurrentMaximizeBattery(&b[4]);
            for (int k = 0; k < 5; ++k)
                if (b[k]) { *out = k; return ADLX_OK; }
            return ADLX_FAIL;
        };
        auto set = [&](int k) {
            switch (k) {
                case 0: return vb->SetMaximizeBrightness();
                case 1: return vb->SetOptimizeBrightness();
                case 2: return vb->SetBalanced();
                case 3: return vb->SetOptimizeBattery();
                default: return vb->SetMaximizeBattery();
            }
        };
        v.choice<int>("varibright.mode", {0, 1, 2, 3, 4}, get, set);
    }
}

#undef TOGGLE
#undef GET
#undef SET

static void visit_all(Visitor& v, int idx) {
    IADLXGPUPtr g = gpu_at(idx);
    if (!g || !g_sys) return;
    if (v.list || !v.want_dev[0]) visit_gpu(v, g);
    if (!v.list && !v.want_dev[0]) return;
    adlx_int gpu_id = 0;
    IADLXDisplayServicesPtr ds;
    IADLXDisplayListPtr l;
    if (ADLX_FAILED(g->UniqueId(&gpu_id)) || ADLX_FAILED(g_sys->GetDisplaysServices(&ds)) || !ds || ADLX_FAILED(ds->GetDisplays(&l)) || !l) return;
    for (adlx_uint k = l->Begin(); k != l->End(); ++k) {
        IADLXDisplayPtr d;
        IADLXGPUPtr on;
        adlx_int id = 0;
        if (ADLX_FAILED(l->At(k, &d)) || !d || ADLX_FAILED(d->GetGPU(&on)) || !on || ADLX_FAILED(on->UniqueId(&id)) || id != gpu_id) continue;
        visit_display(v, ds, d);
    }
}

extern "C" {

// Every setting the GPU and its displays support, with its value. Returns how many there are.
int pc_adlx_settings(int idx, PcSetting* out, int cap) {
    std::lock_guard<std::mutex> l(g_lock);
    std::vector<PcSetting> list;
    Visitor v;
    v.list = &list;
    visit_all(v, idx);
    for (int i = 0; i < (int)list.size() && i < cap; ++i) out[i] = list[i];
    return (int)list.size();
}

// Writes one setting; 0 on success.
int pc_adlx_setting_set(int idx, const char* dev, const char* id, int value, char* msg, int len) {
    std::lock_guard<std::mutex> l(g_lock);
    Visitor v;
    v.want_dev = dev;
    v.want = id;
    v.value = value;
    visit_all(v, idx);
    if (!v.found) return fail(msg, len, -1, "not supported by this GPU, display or driver");
    if (!v.refused.empty()) return fail(msg, len, -1, "%s", v.refused.c_str());
    if (ADLX_FAILED(v.res)) return fail(msg, len, (int)v.res, "%s (ADLX %d)", result_name(v.res), (int)v.res);
    return 0;
}

}  // extern "C"
