// Unreal console variables found by their registered names, and the texture streaming pool the profile's ue_texture_pool raises.
// The rewriter finds each TAutoConsoleVariable the host may write in main (dm/tools/ue_cvar.py: its static constructor's registration, in any Unreal 4 / 5 build) and names it in main's
// fixups (UE_CVAR:<name>); the object holds at +0x10 the pointer to the variable's value, the game thread's copy, then the render thread's. Called on every present (hle_nvn.c)
#include "hle.h"
#include <string.h>

static int rd(uint64_t a, void *out, size_t n) { return a >= 0x1000 && !plat_mem_read(a, out, n); }

// main's offset of the TAutoConsoleVariable registered under `name`, 0 if the rewriter found none (not an Unreal main, not one of ue_cvar.py's NAMES, or registered at two objects)
uint64_t dm_ue_cvar(const char *name) {
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main"))
        for (int k = 0; k < g_mod[i].n_ue_cvar; k++) if (!strcmp(g_mod[i].ue_cvar[k].name, name)) return g_mod[i].ue_cvar[k].off;
    return 0;
}

// PEANUTS: Unreal graphics settings, for every Unreal Engine game whose main has the variables (the rewriter finds them by name: dm/tools/ue_cvar.py NAMES). A preset is an environment switch
// (DM_UE_<NAME>=1: a profile option, the launcher's Graphics choices; live, read every few presents): while it is on the variables it names hold its values, in the game thread's copy and the
// render thread's, written each time because the game's own scalability settings write them again; when it goes off each variable gets back the value it had when the host first wrote it.
// The variables are read where the renderer reads them (shadow map sizes, texture streaming bias, effect qualities, view distance), no callback runs; a variable the game's renderer does not
// read has no effect (Persona 3 Reload's own passes may ignore some: the log's `main: Unreal graphics` lines say what was written)
typedef struct { const char *name; char type; } ue_cv_t;   // type: 'i' int32, 'f' float
static const ue_cv_t UE_CV[] = {
    {"r.Shadow.MaxResolution", 'i'}, {"r.Shadow.MaxCSMResolution", 'i'}, {"r.Shadow.CSM.MaxCascades", 'i'}, {"r.Shadow.DistanceScale", 'f'},
    {"r.Streaming.MipBias", 'f'}, {"r.MipMapLODBias", 'f'}, {"r.MaxAnisotropy", 'i'},
    {"r.SSR.Quality", 'i'}, {"r.DepthOfFieldQuality", 'i'}, {"r.MotionBlurQuality", 'i'}, {"r.AmbientOcclusionLevels", 'i'}, {"r.SSS.Quality", 'i'}, {"r.LightFunctionQuality", 'i'}, {"r.EyeAdaptationQuality", 'i'},
    {"r.ViewDistanceScale", 'f'}, {"r.StaticMeshLODDistanceScale", 'f'},
    {"r.DynamicRes.OperationMode", 'i'}, {"r.DynamicRes.MinScreenPercentage", 'f'}, {"r.DynamicRes.MaxScreenPercentage", 'f'},
    {"r.TemporalAA.Upsampling", 'i'}, {"r.Upscale.Quality", 'i'},
};
enum { UE_CV_N = sizeof UE_CV / sizeof *UE_CV };
enum { SH_RES, SH_CSM, SH_CASC, SH_SHDIST, MIPB, MIPLOD, ANISO, SSR, DOF, MBLUR, AO, SSS, LFUNC, EYE, VDIST, LODDIST, DRMODE, DRMIN, DRMAX, TAAU, UPQ };
static const struct { const char *env; int n; struct { int cv; double v; } set[6]; } UE_PRESET[] = {
    {"DM_UE_SHADOW_MED",  2, {{SH_RES, 1024}, {SH_CSM, 1024}}},
    {"DM_UE_SHADOW_LOW",  3, {{SH_RES, 512}, {SH_CSM, 512}, {SH_CASC, 2}}},
    {"DM_UE_TEX_LOW",     2, {{MIPB, 1}, {ANISO, 4}}},
    {"DM_UE_TEX_LOWEST",  3, {{MIPB, 2}, {ANISO, 1}, {MIPLOD, 1}}},
    {"DM_UE_FX_REDUCED",  3, {{SSR, 0}, {DOF, 0}, {MBLUR, 0}}},
    {"DM_UE_FX_MINIMAL",  6, {{SSR, 0}, {DOF, 0}, {MBLUR, 0}, {AO, 0}, {SSS, 0}, {EYE, 0}}},
    {"DM_UE_DIST_SHORT",  2, {{VDIST, 0.8}, {LODDIST, 1.5}}},
    {"DM_UE_DIST_SHORTEST", 2, {{VDIST, 0.5}, {LODDIST, 3}}},
    // the scene's size: Unreal's dynamic resolution held at a single percentage of the output in each axis, upscaled by the engine before its UI. Persona 3 Reload runs dynamic resolution always on
    // (r.DynamicRes.OperationMode 2, 65 to 100 percent) and its r.ScreenPercentage has no effect, but on the host its heuristic stays at 100: every pass sized from the view, compute too, shrinks
    {"DM_UE_RES_HIGH",    2, {{DRMIN, 85}, {DRMAX, 85}}},
    {"DM_UE_RES_MED",     2, {{DRMIN, 75}, {DRMAX, 75}}},
    {"DM_UE_RES_LOW",     2, {{DRMIN, 67}, {DRMAX, 67}}},
    {"DM_UE_RES_LOWEST",  2, {{DRMIN, 50}, {DRMAX, 50}}},
    // the Upscaler's GSR 2: the engine's temporal upsampling on, so its TAA pass upscales from the scene's size to the screen's, and the host runs that pass as Snapdragon GSR 2
    // (dm/gfx/vk_android/vka_draw.c taa_gsr2 reads DM_UE_GSR2 too); off, the game's TAA at the scene's size and its own spatial upscale after the post effects
    {"DM_UE_GSR2",        1, {{TAAU, 1}}},
    {"DM_UE_TAA_UP",      1, {{TAAU, 1}}},   // the same upsampling with the game's own TAA doing it
};
static void ue_gfx_tick(void) {
    static int tick, nred; static uint32_t orig[UE_CV_N][2]; static uint8_t have[UE_CV_N], applied[UE_CV_N]; static uint32_t last[UE_CV_N][2];
    if (++tick & 7) return;
    int want[UE_CV_N]; double val[UE_CV_N]; int any = 0;
    for (int i = 0; i < UE_CV_N; i++) want[i] = 0;
    for (size_t k = 0; k < sizeof UE_PRESET / sizeof *UE_PRESET; k++) { const char *e = getenv(UE_PRESET[k].env);
        if (!e || atoi(e) != 1) continue;
        { static uint32_t seen; if (!(seen >> k & 1)) { seen |= 1u << k; LOG("main: Unreal graphics: preset %s is on", UE_PRESET[k].env); } }
        for (int j = 0; j < UE_PRESET[k].n; j++) { want[UE_PRESET[k].set[j].cv] = 1; val[UE_PRESET[k].set[j].cv] = UE_PRESET[k].set[j].v; any = 1; } }
    // Unreal's dynamic resolution by number, over the presets above (testing): DM_UE_DYNRES_MODE=0..2 r.DynamicRes.OperationMode, DM_UE_DYNRES_MIN / _MAX=<10..100> its screen percentages
    // the engine's temporal upsampling (testing): DM_UE_TAAU=0/1 r.TemporalAA.Upsampling (the TAA pass upscales to the output, the post effects after it run at the output's size),
    // DM_UE_UPSCALE_Q=0..5 r.Upscale.Quality (the spatial upscale after the post effects when TAAU is off)
    { const char *e = getenv("DM_UE_TAAU"); if (e && (*e == '0' || *e == '1') && !e[1]) { want[TAAU] = 1; val[TAAU] = *e - '0'; any = 1; }
      e = getenv("DM_UE_UPSCALE_Q"); if (e && *e >= '0' && *e <= '5' && !e[1]) { want[UPQ] = 1; val[UPQ] = *e - '0'; any = 1; } }
    { const char *e = getenv("DM_UE_DYNRES_MODE"); int pct;
      if (e && *e >= '0' && *e <= '2' && !e[1]) { want[DRMODE] = 1; val[DRMODE] = *e - '0'; any = 1; }
      e = getenv("DM_UE_DYNRES_MIN"); pct = e ? atoi(e) : 0; if (pct >= 10 && pct <= 100) { want[DRMIN] = 1; val[DRMIN] = pct; any = 1; }
      e = getenv("DM_UE_DYNRES_MAX"); pct = e ? atoi(e) : 0; if (pct >= 10 && pct <= 100) { want[DRMAX] = 1; val[DRMAX] = pct; any = 1; } }
    if (!any) { int a = 0; for (int i = 0; i < UE_CV_N; i++) a |= applied[i]; if (!a) return; }
    uint8_t *base = NULL;
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main")) base = g_mod[i].base;
    if (!base) return;
    for (int i = 0; i < UE_CV_N; i++) {
        if (!want[i] && !applied[i]) continue;
        uint64_t off = dm_ue_cvar(UE_CV[i].name);
        if (!off) { if (want[i] && nred++ < 12) LOG("[RED] main: Unreal %s not found in main by the rewriter (ue_cvar.py NAMES; Prepare the game again): not applied", UE_CV[i].name); continue; }
        uint64_t v;
        if (!rd((uint64_t)(uintptr_t)(base + off + 0x10), &v, sizeof v) || !v) {   // not created yet
            static uint64_t told; if (want[i] && !(told >> i & 1)) { told |= 1ull << i; LOG("main: Unreal graphics: %s at main+%#llx has no value yet (%#llx): waiting", UE_CV[i].name, (unsigned long long)off, (unsigned long long)v); }
            continue; }
        for (int c = 0; c < 2; c++) {
            uint32_t *p = (uint32_t *)(uintptr_t)(v + 4 * (uint64_t)c), cur;
            if (!rd((uint64_t)(uintptr_t)p, &cur, sizeof cur)) continue;
            uint32_t tgt;
            if (want[i]) { if (UE_CV[i].type == 'f') { float f = (float)val[i]; memcpy(&tgt, &f, 4); } else tgt = (uint32_t)(int32_t)val[i];
                if (!have[i] || (!applied[i] && c == 0)) { orig[i][0] = orig[i][1] = cur; have[i] = 1; } if (!have[i]) continue; }
            else { if (!have[i]) continue; tgt = orig[i][0]; }
            if (cur == tgt) continue;
            dm_guest_write_prepare(p, sizeof *p); __atomic_store_n(p, tgt, __ATOMIC_RELAXED);
            if (last[i][c] != tgt) { last[i][c] = tgt;
                float fo, ft; memcpy(&fo, &cur, 4); memcpy(&ft, &tgt, 4);
                LOG("main: Unreal graphics: %s (%s thread) %s %d / %g → %d / %g", UE_CV[i].name, c ? "render" : "game", want[i] ? "set" : "restored", (int)cur, fo, (int)tgt, ft); }
        }
        applied[i] = (uint8_t)want[i];
    }
}

// ue_texture_pool: r.Streaming.PoolSize, the megabytes Unreal's texture streamer keeps resident; past it the streamer drops the top mips of the textures in view. The game's
// device profile sets it (DRAGON QUEST VII Reimagined: 200 on the Switch, 1000 on Windows) and the streaming manager reads it again whenever it changes. The host raises a smaller
// value the game sets to the target, whenever the game sets it back; a larger one, or -1 (no pool size: the engine sizes its pool otherwise), stays. The profile key applies on the
// Mac; on iOS only DM_UE_TEXTURE_POOL turns it on (Documents/env.txt), until an iPhone run shows the memory fits. DM_UE_TEXTURE_POOL=0 leaves the game's value
void dm_ue_cvar_tick(void) {
    static int state = -1, target, nlog; static uint64_t obj_off; static const char *src;
    ue_gfx_tick();   // PEANUTS: the graphics presets (above)
    if (!state) return;
    if (state < 0) {
        state = 0;
        const char *e = getenv("DM_UE_TEXTURE_POOL");
        target = e ? atoi(e) : DM_GAME_UE_TEXTURE_POOL; src = e ? "DM_UE_TEXTURE_POOL" : "game profile ue_texture_pool";
        if (target <= 0) { if (DM_GAME_UE_TEXTURE_POOL) LOG("main: Unreal r.Streaming.PoolSize left as the game sets it (%s)", e ? src : "iOS without DM_UE_TEXTURE_POOL"); return; }
        obj_off = dm_ue_cvar("r.Streaming.PoolSize");
        if (!obj_off) { LOG("[RED] main: Unreal r.Streaming.PoolSize not found in main by the rewriter (ue_cvar.py; %s %d MB not applied)", src, target); return; }
        LOG("main: Unreal r.Streaming.PoolSize at main+%#llx, raised to %d MB (%s)", (unsigned long long)obj_off, target, src);
        state = 1;
    }
    uint8_t *base = NULL;
    for (int i = 0; i < g_nmod; i++) if (!strcmp(g_mod[i].name, "main")) base = g_mod[i].base;
    uint64_t val;
    if (!base || !rd((uint64_t)(uintptr_t)(base + obj_off + 0x10), &val, sizeof val) || !val) return;   // not created yet
    for (int c = 0; c < 2; c++) {
        int32_t cur, *p = (int32_t *)(uintptr_t)(val + 4 * (uint64_t)c);
        if (!rd((uint64_t)(uintptr_t)p, &cur, sizeof cur) || cur <= 0 || cur >= target) continue;
        dm_guest_write_prepare(p, sizeof *p); __atomic_store_n(p, target, __ATOMIC_RELAXED);
        if (nlog < 8) { nlog++; LOG("main: Unreal r.Streaming.PoolSize (%s thread) %d → %d MB (%s)", c ? "render" : "game", cur, target, src); }
    }
}
