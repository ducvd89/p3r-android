# Persona 3 Reload (`040091C0232EE000`)

> Working notes, kept as they were written, oldest first. File names under `dm/`, `android/` and `peanuts/` are those of versions up to 1.1.5; the code is Rust in `crates/` since 1.2.0, and what a section calls open may have been solved in a later one.

<!-- PEANUTS: Android port profile, brought up for the AYN Thor port of 2026-12-13. -->

A **Switch 2** title (title ID `04…`), ATLUS, **Unreal Engine 4** on its own *Sage* renderer
(`SF_GLSL_SAGE` / `SP_GLSL_SAGE` shaders, `xrd777/Content/Paks/pakchunk*-Sage.pak`), NVN2, CRIWARE.
Update **v262144** over a base whose RomFS is empty (the update carries the whole game); 14 add-on
costume DLCs. Modules `main`, `subsdk0` (NintendoSDK_movie) and `sdk`; SDK **19.3.5**, built for the
Switch 2 (spec: Ounce, a 9 GB app pool, a 39-bit address space).

The dump is a full-game `.nup` (`Persona 3 Reload [040091c0232ee000][v262144].nup`, 21.65 GiB):
base + update + 14 DLC, verified with `nximport_cli verify`.

## Status

Provisional. The pack is **code-only** (`pack_android.py --no-shaders`): the shader split finds the
game's shaders but its Unreal reader does not read them yet (below), so the device translates the
shaders at run time. Boots and plays on the AYN Thor on Turnip (see the port's HOW-TO-PLAY).

## Shaders — what the split found and why the library is empty

The game keeps its shaders **inline**, the OCTOPATH TRAVELER II / DRAGON QUEST VII pattern: no
`.ushaderbytecode` shader code archives (`uepak job` reports 0 records), but

- the engine's global shaders in `Engine/GlobalShaderCache-SF_GLSL_SAGE.bin` inside
  `pakchunk0-Sage.pak` (version 11, Zlib blocks, 2,400 `LSLG` records), and
- each material's shaders in its cooked package, the export bundles of the `pakchunk*-Sage.utoc`
  IoStore containers (encrypted, the key of the `.pak` beside them opens it).

`shader_split.py` (`ue_inline_shaders`) finds the records — each starts with `LSLG` and a stage tag
(`SP`, `SV`, `SC`) — but `uepak.lslg` refuses every one: *"the shader record at … is not an LSLG
record of the known layout"*, and the split ends `shaders: 0`.

The records are a layout the reader does not know yet. Measured on `MM_UI_MaskDraw.uasset`
(pakchunk1-Sage.utoc), 15 records, each:

```
'LSLG' stage-tag | parameter header | u32 name-len | name ("MM_…/0:/Engine/Private/….usf")
| u32 (varies: 0xc54 for these pixel shaders, not a size) | code area | u32 (0xd8 / 0xe8)
| a 101–116-byte blob starting with the NVN2 magic 34 12 76 98 and version 0xc9
```

The code area runs from after that u32 to 4 bytes before the blob. The blob is **not** a
spec-conform NVN2 control section: its `+0x30`/`+0x38`/`+0x40`/`+0x44`/`+0x4c`/`+0x56` fields
(`dmsh_ampere.py`) hold no lengths and no stage byte, and no u32 anywhere in the record equals the
code area's length, so `check()`'s NVN2 rule (`control +0x44 does not match the code area length`)
cannot pass on it. The game evidently rebuilds a proper NVN2 control from these records at run
time; the on-disk blob is a compact serialisation, not the control the host is handed.

So the pairs the host sees are not yet known from the files. The way to them is the documented one
for a game the split cannot read (NEW-GAME.md, "Games the PC split cannot read"): boot the
code-only pack with `DM_NVN_SHDUMP=<folder>`, let the device hand every shader to NVN2, and write
the tables from the captured control sections and code areas. That is the next step for this
profile; until then it carries no shader library and the device translates.

## Memory

The survey's Unreal guess, unmeasured: `mem_reserve 0x1028000000`, `mem_alias 0x1000000000`,
`app_pool 0x240000000` (the Switch 2 sdk's 9 GB pool), `sys_resource 0x5000000`,
`address_space 39`. The rewriter cuts Unreal's allocator and fits the engine region to the alias
region (`dm/tools/ue_malloc.py`, `ue_region.py`) as for every Unreal 4 / 5 main.

## Open

- The shader library: capture on the device, then a reader for the inline Sage records (above).
- Frame rate: Unreal paces by elapsed time; whether `fps_target` / the FPSLocker rows are needed
  is unmeasured here.
- The 14 DLCs are not in the pack's add-on list yet.
- Not tested: the Qualcomm system driver.
## Render scale, GSR 2 and Unreal graphics options (2026-12-13 / 14, AYN Thor, Turnip v27.0.0-R4)

Measured with the game in the school hall at 1080p.

### GSR 2 as the game's TAA (`DM_VK_TAA_GSR2`, profile `dlss_standin 1`)

- The game's TAA compute `18f5e79357d48c1b` is replaced by GSR 2 (`vka_draw.c taa_gsr2` → `vka_dlss.c vka_dlss_taa`; motion from depth in `gsr2/gsr2_convert.comp`, fallback `gsr2/taa_motion.comp`).
  The table (binding 2): +0x20 output, +0x40 colour, +0x50 depth; motion is rebuilt from the reversed depth and the clip-to-previous-clip matrix (binding 5, c4 vec4 122..125);
  the jitter is c4 vec4 30 (this frame) and 73 (last), NDC.
- Signs checked on the Thor by eye on moving edges: motion `+1` is right (`mv=-1` was worse), the jitter must be flipped (`jx=-1,jy=-1` better). The flip is now the default for this
  TAA path only (`vka_dlss.c`, `tx` set); `DM_VK_UPSCALE_DEBUG=jx=1,jy=1` restores the old signs.
- Before the fused pass, GSR 2's five passes run at the output size and take 3.4 to 5 ms of the GPU frame. With the scene not really scaled (below) they buy only anti-aliasing: GSR 2 off
  (live `env DM_VK_TAA_GSR2=0`) took GPU 32 → 28.6 ms and 30 → 34 fps.
- `TAA GSR2: colour … depth … do not fit: the game's TAA runs` (logged once) means colour and depth had different sizes for a frame; seen once early in a run.

### Render scale options (group "Render scale (GSR 2)", `DM_VK_RSCALE_*`, `DM_VK_RS_LIVE`)

- Choices Ultra Performance 1/3, Performance 1/2, Balanced 0.58, Quality 2/3, Native (AA); no choice = the game's own picture. Scale factors are in twelfths (`VKRS_ONE` = 12).
  Live: `DM_VK_RS_LIVE=1` arms the machinery at 1x, a choice in the launcher panel is pushed through the control file (`env K=V`, `GameUpscaler.pushGroup`), `vka_rs_retarget`
  makes every scaled image 1x again and the next target use scales it at the new factor.
- Passes after the game's TAA stay at 1x (text, HUD, post chain): `vka_rp_rs` downs a scaled image used by a pass after `g_taa_done_frame` (`RS_WHY_POST_TAA`). Such an image has
  `rs_re` set: the shapes kept at 1x (deny table, filled by pass-mix and fetch-mix events) no longer hold it back, so it scales again at its next use before the TAA.
  A post-TAA target that is not 16:9 (the 6144x2048 shadow atlas) is denied for good, otherwise it was blitted up and down every frame (4300 swaps).
- **Result: the scene cannot be scaled cleanly.** With the game's passes as they are only about 6 to 25 of about 190 passes a frame scale. The G-buffer pass (6 targets, `#2601` HDR colour) stays 1x
  because `#2601` is a compute-written storage image, which the host refuses to scale.
  - Experiment `DM_VK_RS_STORAGE=1` (default 0): lets such targets scale and sends them back to 1x when a shader binds them as storage (`vka_tex.c img_storage_upgrade`; the binding
    path only called it for images without storage use before). fps 23 → 43, but the picture was broken: dark speckled patches, blocky shadow edges.
  - Experiment `DM_VK_RS_NOHELP=1` (default 0): a shader with no scale helper gets the scaled textures it is given brought back to 1x. fps fell to 21.9 (12,000 size swaps) and the
    picture was still wrong.
  - Both stay in the code, off. `DM_VK_RS_KINDS=1` logs what each no-helper shader fetches. The log line `res scale: pass at 1x (frame, n, could, all): #serial WxH fmt rsc no re` says why a
    multi-target pass stays at 1x (first 30 only); `res scale: can't scale texture serial …` gives the reason an image refuses (first 40).

### Why: the 31 shaders with no scale helper (the translator)

`DM_VK_RS_KINDS=1` on the Thor listed, among the shaders the game made in the first minutes:
- 9 fragment shaders, one fetch from a **3D** texture each (volumes: harmless, 3D images are never scaled);
- 2 fragment shaders (`73850d6671499cea`, `c58b92d765b17873`), 16 size queries of 2D textures (the full-screen composite passes);
- about 17 compute shaders (`18f5e79357d48c1b` = the TAA, `1e6f53a885fbc21a`, `1e7b389c34f114cd`, `3fdbeae59111ae57`, `3fdd45586d31a96a`, `4831dc58d11b7dd1`, `5cecbd1ffd725ad8`,
  `64ecb40cfb67079c`, `84791510b7baadb9`, `8c3d721751181906`, `a46c04750eccfd29`, `a60fd453fffbcaf8`, `ac9d74de2b8fc9e5`, `b558948fb4567fc1`, `d2d0c782127bae23`, `f7b33f54e1ebca09`)
  that fetch screen-sized 2D textures by pixel and write buffers or storage images (tile and light work).

Probable cause, from the translator source and not yet checked against the SPIR-V: `dm/third_party/ryujinx/src/Ryujinx.Graphics.Shader/Translation/Transforms/TexturePass.cs` adds
`TexelFetchScale` / `TextureSizeUnscale` only when `!isBindless && !isIndexed`; the helper reads `render_scale[1 + descriptor index]` (`HelperFunctionManager.cs`). A texture chosen at run
time from the pool has no fixed slot, so no helper. Making it scale needs a per-pool-texture scale table (support buffer, filled per draw and dispatch by the host), the translator
change, the whole shader chain regenerated and byte-compared (CONTRIBUTING.md, "The shader chain is one thing"), the phone's library rebuilt, and then compute dispatch sizes and the buffers
they write at screen size checked too. Not started. Estimated as days, with an uncertain result.

### Memory growth with the camera moving (`DM_VK_TBUF_SWEEP`)

While the camera moves the game makes a new NVN buffer texture (target 10, shape 16384x16, about 1 MiB, new serial each time, 20 to 100 a second) over a new ring-buffer address and never
finalizes it. The host made an image for each and never evicted them; at about 6 GB of images the game was killed. `DM_VK_TBUF_SWEEP=1` (profile option "Free unused buffer images")
evicts those images when unused for N frames (`vka_tex.c img_dead_sweep_locked`; `=<frames>` sets N; `1` = 120). At 30 frames some frames drew black (gone when the sweep was off). See
the gameplay measurements below. Diagnostics: `DM_VK_MEMLOG=img=3`, the control line `stats`.

### Unreal graphics options (groups Shadows, Textures, Post effects, View distance; `DM_UE_*`)

- `hle_uecvar.c ue_gfx_tick` (called each present from `dm_ue_cvar_tick`) holds the console variables of the chosen presets in the game thread's and the render thread's copy and gives the
  game's value back when the preset goes off. Live. The variables are found by the rewriter by registered name (`dm/tools/ue_cvar.py` NAMES, written to main's fixups as
  `UE_CVAR:<name>`); this main has all but `r.Shadow.RadiusThreshold`, `r.SkeletalMeshLODBias`, `r.LightShaftQuality`, `r.Shadow.Quality`, `r.TranslucencyLightingVolumeDim`, `r.VolumetricFog`.
  `dm.h`'s `ue_cvar` table grew from 8 to 48 entries (a table that is too small ends the game at start: "too many Unreal console variables").
- Values seen written: shadow maps 1024/2048 → 512, cascades 4 → 2, `r.Streaming.MipBias` 0 → 2, `r.MipMapLODBias` 0 → 1, `r.MaxAnisotropy` 8 → 1.
- **The pack on the phone has to carry the new `UE_CVAR` rows**: it was made before them, so the rows were added to its `main.fixups.tsv` by hand (offsets from `ue_cvar.find_all` over the
  patched main). A pack made by the new on-device packer (the APK carries `ue_cvar.py`) should have them; not checked.
- Result with Shadows Low, Textures Lowest, Post effects Minimal, View distance Shortest on: draws 1700 → 1240 a frame, GPU 41 → 32 ms, 23 → 30 fps (locked at 30 by the 33.3 ms
  budget). GPU busy 99 % at 680 MHz: GPU bound, no stall. The profile (`DM_VK_GPUPROF=9`): 207 passes 26.8 ms, barriers and waits 4.9 ms, GSR 2 passes about 4.8 ms; the largest steps are
  1 to 2 ms full-screen 1080p passes. Which option gives how much is not measured (switch them off one at a time).

### Boot to the main menu (not solved)

The intro (about 45 s of logos and the caution screen, then CRI Mana movies through the movie decoder, first one at about frame 2570) is the game's title state machine
(`ETitleState::TS_Caution`, `AtlusLogoMat`, `PressAnyButtonMat`). `-nomovie`, `-nosplash`, `-ExecCmds` are not in this build; `-ini:` is. Passing
`-ini:Game:[/Script/CriWareRuntime.CriWarePluginSettings]:bUseManaStartupMovies=False` (and `Engine:`) through `DM_GAME_ARGS_ADD` reached the game but did not skip the first movie.
Pressing Plus from the host (`DM_FASTBOOT` + `fastboot_env DM_KEYS=…`) was tried and dropped at the owner's request. Open.

### Checked and not the cause

Launcher app (about 89 MB), pack service (about 105 MB), live shader builder (idle), guest memory (about 2.5 GB) in the memory growth; CPU in the low fps (the replay thread needs about 10 ms a frame, threads far below one core).

### Gameplay frame timing (2026-12-14)

AYN Thor, Adreno 740, Turnip v27.0.0-R4 only, build `d6c415c3d1ff71490b10784f46ec5c2a`. Balanced, Shadows Low, Textures Lowest, Post effects Minimal, View distance Shortest, 60 fps cap.

- `DM_VK_TAA_FUSED=1` reprojects the centre depth in GSR 2 conversion and lets RCAS write straight to a compatible RGBA16F storage output. With `DM_VK_GPUPROF=10`, the median time attributed to `vka_dlss.c` in consecutive five-second windows with about 1,480 draws was 3.46 and 3.47 ms, 4.59 and 4.63 ms with fusion off, then 3.43 ms with it back on. Set `DM_VK_TAA_FUSED=0` live to compare. Mismatched depth and colour sizes during startup still fall back to the original TAA.
- The old 240-frame buffer retention reached 3,487 MiB of images. During a slowdown to about 5 fps, texture preparation alone averaged 161 ms per frame across eight reporting windows. Switching to 120 released 930 MiB in the first sweep. The old sweep still stalled every 60 frames, including 177–581 ms frames in a stretch of ten consecutive sweeps. The new sweep checks buffer images every frame and refreshes their registered IDs in one walk. General render-target cleanup keeps its 60-frame interval.
- Two consecutive sets of twelve five-second pace reports from separate runs, both with fusion on, profiling off and 120-frame retention. With the old 60-frame sweep (frames 9452–10850), mean 23.2 fps, 1,482 draws/frame, 23 logged frames over 100 ms, longest 994.1 ms. With per-frame cleanup (frames 4009–5608), mean 26.6 fps, 1,412 draws/frame, 21 logged frames over 100 ms, longest 163.5 ms. The second run included movement and a wider range of draw counts. These are observations, not a fixed camera replay. The 5 fps collapse did not recur in this minute. Shorter hitches remain.

### Short drops after the sweep change

A later run on the same build and driver showed a shorter dip. Frames 7907–7913 took 125–222 ms each. Frame 7909 spent 204.8 ms inside the new-image path. No shader or pipeline compilation was logged for those seven frames. Five-second averages hid this burst. A separate 65-second simpleperf recording of the replay thread during play had 6,221 of 17,744 user CPU samples in `unref_locked`, including the scan in `vksm_del_im` (symbolicated with the matching unstripped host). That recording was taken after the burst, so it isolates an expensive operation without proving what happened in every slow frame.

The follow-up APK keeps a per-image list of serial-map slots. In a second 65-second recording, 47 of 12,799 replay-thread user CPU samples were in `unref_locked` (0.37%, previously 35%). The workload differed and the buffer lifetime changed from 120 to 75 frames partway through. A five-second window before that switch still fell to 9.1 fps. In a separate 25-second call-chain recording, 411 of 3,787 samples were inside `memcpy_opt` called from `upload_rows_tracked` for buffer textures. Reducing the live lifetime to 60 frames still left individual frames over 160 ms. The APK keeps 120 as the option's setting. A next measurement should distinguish how many of the rows in the first-to-last dirty page range actually changed and how many are recopied for multiple images over the same memory.

### Buffer uploads and dump check (2026-12-14)

On the Thor with Turnip v27.0.0-R4, build `d6c415c3d1ff71490b10784f46ec5c2a`, the launcher enabled `DM_NVN_SHDUMP`. The loaded-library path in `vka_shader.c` writes only for missing shaders. There were no missing-shader messages and the capture folder's names, sizes and timestamps stayed unchanged during testing. The peek, image and NaN dump switches were unset. The shader control copy in `hle_nvn.c` runs at program setup. The replay-thread copying observed in the earlier profile was buffer texture staging in memory.

With the profile's buffer sweep enabled, tracked buffer images unused for four frames may retire when no registered ID names any alias and the existing hold, write and fence checks pass. A registered image still gets the longer retention window. `DM_VK_TBUF_UNBOUND=0` disables the early retirement. `DM_VK_TBUF_RANGES=0` restores whole-row updates. The buffer updates log every 120 frames counts re-upload staging bytes and the equivalent whole-row bytes, excluding initial uploads.

In seven complete 120-frame intervals after re-enabling partial updates, the renderer staged 1,798 MiB against 2,886 MiB for whole rows (37.7% less). With early retirement disabled at frame 4209 and restored at frame 4621, two complete 120-frame intervals staged 6,062 MiB. The three full five-second pace reports between those changes averaged 14.7 ms in texture preparation and 26.2 fps. The player was moving, so the workload varied.

After clearing both live test overrides, frames 5367–7266 covered 65 seconds without a crash. The thirteen five-second reports averaged 29.1 fps (24.2–34.6) and 5.3 ms of texture preparation. Longest logged frame 68.3 ms. Across the fifteen complete 120-frame intervals, staging took 5,568 MiB for 9,955 MiB of whole rows (44.1% less). Image turnover was still high (192,976 early retirements), and draw recording remains expensive in the busiest scenes. The run does not establish long-term stability or visual parity.

### Classroom lighting test (2026-12-14)

**Fixed on the Thor.** The player confirmed that the classroom green tint disappeared after
installing the build with **Wait for lighting shaders** enabled (`DM_VK_CS_WAIT=1`).

AYN Thor, Adreno 740, Turnip v27.0.0-R4, main `d6c415c3d1ff71490b10784f46ec5c2a`.
The classroom had green lighting on several 3D surfaces while the dialogue UI retained its colors.
The cast persisted across live changes to buffer upload ranges, unbound image retirement,
Unreal quality options and anti-aliasing. Two five-second intervals in the stationary scene
before the lighting change measured 29.6 and 29.4 fps with median GPU time 24.7 ms.

The compute lane started during scene loading just after an integer image variant was requested.
A missed one-time dispatch can leave persistent textures incomplete. The test profile recommends
`DM_VK_CS_WAIT=1` to wait on both original and retyped compute pipelines. Graphics compilation
can still run asynchronously. A first visit may stall on a cold pipeline cache. A live toggle
cannot replay earlier dispatches. A skipped lighting dispatch remains the suspected cause.
No controlled comparison with compute waits disabled on a fresh load was performed.

The 41 MB test APK installed over `com.cid.p3r` and reached the network notice on the Thor.
Logcat confirmed `DM_VK_CS_WAIT=1` and the main build above. Three five-second startup
samples measured 30.1, 30.0 and 29.8 fps.
The earlier 65-second gameplay run predates this build. Only Turnip was tested.
All 22 profile tests passed under Python 3.12.

### Replay CPU cost and GPU breakdown (2026-12-14, later)

AYN Thor, Adreno 740, Turnip v27.0.0-R4 only, main `d6c415c3d1ff71490b10784f46ec5c2a`, school building 1F.

- **With "Free unused buffer images" off** (the launcher's saved choice on the phone was off although the profile recommends it) the run fell to 11 fps: 9,640 CPU-written
  buffer images alive, texture preparation 78 ms a frame, about 25,000 write-protection faults a second. Turned on live (`env DM_VK_TBUF_SWEEP=1`): 26 fps at once.
- **Replay CPU** (commit `e0c9753`): about 11 % of the replay thread was KGSL GPU memory allocate and free (the staging allocator freed 16 MiB blocks each upload retire and
  made them again, about 127 MiB staged a frame), 3.7 % `getenv` (`DM_VK_TEX_PEEK` read per binding) and 5.6 % the sweep's walk over every registered ID. After it: replay
  thread 77 → 31 % of a core, recording about 30 → 9-15 ms a frame; scratch holds at 256 MiB. The frame is GPU bound from here.
- **GPU, standing in the entrance hall** (`DM_VK_GPUPROF=60`, 16 frames): 35 ms a frame, steady. Passes 31 ms (about 182), dispatches 3.3 ms. Seven full-screen 1080p passes
  of 1-3 draws (lighting and composites, pixel keys `c58b92d765b17873`, `39b62a40972f6449`, `b36ed110d92ab978`/`df531fba14a47082`, `b6e377d0c80a4e27`, `4ebcf1b0b0518298`,
  `0b0dcd934d3ee178`) take about 10 ms; the six-target G-buffer passes about 5-6 ms.
- **Not the cause:** the in-pass part splits (`DM_VK_CHUNK_PASS=0` live: 34.7 → 34.9 ms GPU p50, no gain) and GSR 2 in place of the game's TAA (the game's TAA compute
  `18f5e79357d48c1b` costs 2.8 ms itself; GSR 2's passes about 3.8 ms: 35.0 ms GPU with it off, 35.8 ms with it on).
- **Unreal presets, live, against Shadows Medium + Post effects Reduced** (34.6 ms, 28.2 fps; three or two five-second reports each): Shadows Low 33.1 ms, 29.5 fps
  (draws 1,460 → 1,325); Post effects Minimal 32.5 ms, 30.0 fps; both 31.0 ms, 31.6 fps. Back to Medium + Reduced: 34.9 ms, 28.0 fps.
- Beyond these presets the remaining GPU time is the game's own full-screen work at 1080p: rendering the scene below 1080p (the translator route in "Why: the 31 shaders
  with no scale helper") is the remaining large lever.

## Scene resolution through Unreal's dynamic resolution (2026-12-15, AYN Thor, Turnip v27.0.0-R4)

The lever the previous section left open, without the translator: let Unreal draw the scene smaller itself (the idea came from Asterwake's Ocarina of Time, which edits
that game's own dynamic-resolution table). The game runs dynamic resolution always on (`r.DynamicRes.OperationMode` 2, `r.DynamicRes.MinScreenPercentage` 65,
`MaxScreenPercentage` 100, a 33.3 ms budget in its device profile), but on the host its heuristic stays at 100 percent. Holding min and max at one value
(`hle_uecvar.c` presets `DM_UE_RES_HIGH/MED/LOW/LOWEST`: 85, 75, 67, 50; game menu Graphics › Scene resolution; live) shrinks every pass the engine sizes from the
view, compute ones included, and the engine upscales before its UI, so text and HUD stay sharp. The picture is correct, softer.

- `r.ScreenPercentage` (written 100 → 60 and 50, with and without `r.TemporalAA.Upsampling` 1) changes nothing: dynamic resolution decides the size.
- Corridor of School Building 1F, standing still, 2,700 draws, Shadows Low + Textures Lowest + Post effects Reduced + View distance Shortest, live, two five-second
  reports each: 100 % 41.2 ms GPU, 23.1 fps; 75 % 33.0 ms, 28.0 fps; 67 % 31.7 ms, 29.4 fps; 60 % 29.5 ms, 31.3 fps; 50 % 27.0 ms, 34.2 fps; back to 100 % 41.2 ms.
  Forcing `OperationMode` 1 lets the game turn it off (41.6 ms); 2 brings the cap back.
- Below about 60 % the replay thread (recording 22-24 ms a frame at 2,700 draws) becomes the next limit.
- The pack needs `UE_CVAR` rows for the three variables (`ue_cvar.py` NAMES). The phone's pack has them only because they were added by hand to
  `packs/040091C0232EE000/main.fixups.tsv` (`r.DynamicRes.OperationMode` 0x85f8830, `MinScreenPercentage` 0x85cab38, `MaxScreenPercentage` 0x85cab50);
  a pack made after the on-device packer's stage is rebuilt finds them itself. Testing switches: `DM_UE_DYNRES_MODE`, `DM_UE_DYNRES_MIN`, `DM_UE_DYNRES_MAX`.
- The Render scale (GSR 2) choices (`DM_VK_RSCALE_*`, `DM_VK_RS_LIVE`) and the Upscaler row's stand-in modes (`dlss_standin`) are gone from the profile: Scene
  resolution does what they could not. The host code stays (`vka_resscale.inc`, `vka_draw.c` `taa_gsr2`, switch `DM_VK_TAA_GSR2`).

## Guide (2026-12-15, AYN Thor, Turnip v27.0.0-R4)

The bottom screen's Guide page (and the panel over the game) follows the in-game date with a day-by-day guide the player installs themselves (game menu ›
Peanuts › Guide; the app ships none, `dev.peanuts.guide`). The date comes from the HUD's date object, found by the host (`dm/peanuts/peanuts.c` `cal_poll`,
profile `guide_calendar 2009-04-01`, on with `DM_PN_GUIDE=1`):

- Layout {u32 days since 2009-04-01, u32 month, u32 day, u8 weekday (0 Sunday), …}, 0x18 after the HUD widget's 960 x 540 floats. Found with the scanner
  (`new u32 7`, then `next = 8`, `next = 9` across two in-game days: 10 candidates, one with the month before it and the weekday after it): 8, 4, 9, 4 on
  Thursday 4/9. Its address moves every run, and the objects that pointed at it were temporary buffers, so no static pointer chain was found.
- Hundreds of other objects agree with the calendar too (tables, schedules, zero-filled data around 4/1 to 4/5, earlier HUD instances that keep their days):
  the finder keeps only objects with the HUD's mark and takes the latest day among them. It searches every 60 s (0.4 to 0.7 s on a worker thread over the
  guest memory and the malloc heap, about 2 GB), and reads the object it found every two frames. Checked: after loading a 4/7 save the page showed 4/7
  (a first search during the load saw the HUD still at 4/6).
- The scanner (`peanuts.c` `scan_ranges`) searches the malloc heap too since this work: the game's Unreal heap is a host malloc zone (`hle_uemalloc.c`), which
  is Scudo's heap on Android.

## Upscaler (2026-12-15)

At Scene resolution below 100 % the game's TAA (compute `18f5e79357d48c1b`) runs at the scene's size (1288 x 724 at 67 %: its parameter block holds 1287 x 724 in, the
output texture is 1288 x 724 too) and a spatial upscale after the post effects makes it full size. Unreal's temporal upsampling (`r.TemporalAA.Upsampling`, `DM_UE_TAAU`) makes the
TAA pass upscale instead: a different compute variant, `48613c29ab1fbb62`, with the same table (+0x20 output, now 1920 x 1080; +0x40 colour and +0x50 depth at 1288 x 724) and
constants, so `taa_gsr2` (`vka_draw.c`) runs it as Snapdragon GSR 2 as well.

- Graphics › Upscaler: TAA (the game's, no option), TAA upscaling (`DM_UE_TAA_UP`: temporal upsampling on), GSR 2 (`DM_UE_GSR2`: temporal upsampling on and the pass as GSR 2). Live.
- AYN Thor, Turnip v27.0.0-R4, Paulownia Mall at 67 %: GPU p50 19.5 ms with the plain TAA, 20.4 ms with TAA upscaling (46 to 48 fps both). TAA upscaling looked the best of the three to
  the player. GSR 2's cost is not measured. TAA upscaling is the recommended Upscaler since the town map fix below (game.tsv `recommend any option.DM_UE_TAA_UP=on`).
- **Town map (fixed 2026-12-15, `vka_draw.c ue_view_fix`, `DM_VK_UE_VIEW_FIX`).** With temporal upsampling on, the map's 3D view stayed in the top-left 1288 x 724 of the screen. The map does go
  through the upsampling TAA (`48613c29ab1fbb62`, 1920 x 1080 out); the cut comes from the pass after the tonemapper, the post-process material `MM_EN_P_FLD_GaussianBlur` (pixel shader
  `33ee9bcf486c6486`, full-screen viewport). It maps the pixel to its input through the view uniform buffer (c4: `BufferSizeAndInvSize` +0x840 for the centre, `ViewSizeAndInvSize` +0x820 for
  the tap step) and skips taps outside 0..1; Unreal 4.27 leaves the scene's 1288 x 724 there after the upsampling, so everything past it lost its picture (its sharp sample uses the pass's
  own viewport block c3 and was right). The host now binds that draw a copy of the buffer with both sizes and `BufferBilinearUVMinMax` set to the draw's viewport, only when the viewport is
  larger than the view size (never with the plain TAA). Checked on the Thor (Turnip v27.0.0-R4, build `d6c415c3d1ff7149`), TAA upscaling at 67 %: the map is full screen, log line
  `Unreal view sizes for a post-upsampling material: pixel shader 33ee9bcf486c6486, view 1287x724 buffer 1288x724 -> 1920x1080`. GSR 2 replaces the same TAA pass, so the same draw follows
  it; not looked at on the device. Other materials with the same habit would need their pixel key added (`DM_VK_UE_VIEW_FIX=<key>,…` to try one live).
- `r.Upscale.Quality` (`DM_UE_UPSCALE_Q=0..5`, live) sets the plain TAA's spatial upscale; the game's value is 2; 5 (Unreal's Gaussian unsharp mask) is a new shader variant (built live in
  about 30 s). Its look against TAA upscaling is not judged yet, its cost not measured.
- `48613c29ab1fbb62` is in `shader_seen.tsv`, so Prepare builds it.

## Prepare list and the launcher's shader check (2026-12-15, AYN Thor, Turnip v27.0.0-R4)

- `shader_seen.tsv` is the Prepare list: every shader captured during the owner's play is added before a release (1,347 keys on 2026-12-15; with paired pixel
  shaders Prepare builds 1,349). TAA upscaling and GSR 2 need no shader of their own beyond it: their 11 keys that the plain TAA does not draw (the upsampling TAA
  `48613c29ab1fbb62` and bloom-chain variants) were listed already (GPU pass lists per mode in Paulownia Mall).
- A library's stamp (`inputs.tsv`) does not cover `shader_seen.tsv`, so an app update that adds shaders to the list left the older library "current". The launcher
  now compares the pack's libraries (main and `shaders/live/`) with the list the APK ships (`shaderkeys/<title ID>.keys`, build.gradle `nxShaderKeys`;
  `dev.nxnative.android.ShaderCoverage`, called from `Pack.libraryProblem`): missing keys make it a "Shaders needed" problem, so Prepare runs its shaders step
  alone (code kept) and `shader_reuse.py` keeps the shaders already made. `shaders/v-<V>/coverage.tsv` stops a loop over keys that cannot be made: once the library
  was written again for the same list, what it still lacks is taken.
- Checked: a cleared cache (libraries, pipeline cache, captures moved to `/sdcard/p3r-backup/shadercache-20261215/`) prepared from the .nup to a library of exactly
  the 1,349 listed keys (shaders step 10 s; the reuse copy in app storage kept 1,236). The old 1,270-key library put back: the launcher logged "lacks 79 of them",
  ran the shaders step only (2 min 1 s, almost all of it the targeted split of the .nup; translation 3 s, 1,297 kept), the library then held all 1,349, and the game
  started.

## Sound (2026-12-15, AYN Thor)

- All of the game's sound goes through CRI's own output (`audio #0`, AudioOut opened at `main+0x45de714`, 6 channels): `DefaultEngine.ini` sets
  `[/Script/CriWareRuntime.CriWarePluginSettings] UseUnrealSoundRenderer=False`, `SoundRendererType=1`. Movies' sound too (`CriManaSoundAtomEx`).
- Unreal's audio renderer (renderer 0, 32 kHz) gets two stereo voices whenever a movie plays, and they always carry silence: the game writes zeros into its
  four 16 KiB wave buffers. That is expected, not a host fault: a silent anime cutscene was the game's own **Anime audio** option switched off.
- Story cutscenes (`MS_Event_Main_*_M_Movi.usm`) carry two ADX audio streams, the intro movie one. `DM_AUDREN_HIST` (env file) logs each output's loudest
  sample a second and each renderer's commands, to tell which output carries a sound.

## Battle guide (2026-12-16, AYN Thor, Turnip v27.0.0-R4)

Goal: while a fight runs, the bottom screen shows its enemies and how each takes every element, read from the player's own game (nothing of the game in the
app or the repository). Owner's choices: data from the game file plus the live fight; all affinities shown (not only those revealed in game); no tabs: the page
replaces the date guide by itself when a fight starts and goes back when it ends.

### Enemy table from the game file (`enemy_table.py`, this folder)
- `enemy_table.py <pack dir> <game file> [<language>]` writes `<pack>/enemies.tsv`: `# enemies v1 <lang>`, then `id, level, max HP, name, ten letters`
  (`-` neutral, `W` weak, `R` resist, `N` null, `P` repel, `D` drain). 601 rows, 1.6 s on the Mac.
- Reads three cooked assets with tagged properties (FPropertyTag; no class layout needed) from the IoStore containers (encrypted: the key from main through
  `uepak.Keys`; the chunks are Zlib, no Oodle): `Content/xrd777/Battle/Tables/DatEnemyDataAsset` (`Data[id]`: level, maxhp, maxsp, ...),
  `.../DatEnemyAffinityDataAsset` (`Data[id].attr[0..18]`, u16 each) and `Content/L10N/<lang>/Xrd777/Blueprints/common/Names/DatEnemyNameDataAsset`
  (`Data[id].Name`, FText; the base asset's names are Japanese).
- **Use the `xrd777` tables, not `Astrea`.** `Content/Astrea/...` holds a second set with other levels and HP (likely Episode Aigis). The first table read
  Astrea's; the game's Analyze screen (a level 16 shadow, id 138) matched only the xrd777 row. Paths are compared without case (the L10N folders spell `Xrd777`).
- Affinity u16: low byte the damage rate in 20ths (0x14 normal), high byte one flag: `0x0800` weak (`0x8800` on Light/Dark: weak too), `0x1000` resist,
  `0x2000` and `0x0100` null, `0x0200` repel, `0x0400` drain. Element order of attr[0..9]: Slash, Strike, Pierce, Fire, Ice, Elec, Wind, Almighty, Light,
  Dark (attr[10..18] ailments, not shown). Checked against the game's own Analyze screen with every affinity revealed (drain, weak, resist, neutral all as the
  table says) and against three shadows on a public page (one variant differed on two elements there).
- Also in the containers, not used yet: `DatEncountTableDataAsset` (1,951 encounters: `id[0..4]` the enemies, flags, ...).

### On the phone (`dev.peanuts.guide.EnemyTable`, PackService `MSG_ENEMY_TABLE` 11 / `_DONE` 12)
- GameActivity tells EnemyTable the pack, the game file and title (`EnemyTable.where`); the battle page asks the packer for the table when `enemies.tsv` is missing.
  PackService runs `dm/games/<title>/enemy_table.py` as a short tool (busy while a build or another short tool runs), DM_NUP_FD for a picked .nup; log
  `files/enemy_table/<title>.log`. The language follows the phone's when the game has it, else English.
- Not yet run on the phone: the Thor's `enemies.tsv` was pushed from the Mac. The phone's Python has lz4 (stage site-packages) and the tool and its modules are in
  the APK's tools.zip; the AES path off the Mac (`_nxaes`) is untested here. To test: delete `packs/040091C0232EE000/enemies.tsv` and open the page.

### Finding the fight's units in memory (`peanuts.c` `btl_poll`)
- **Unit record (checked on the Thor, 2026-12-16):** u32 words, from 8 bytes before the id: `0xA001`, `2` (header), enemy id (+0x00), current HP (+0x04, 0..the
  table's max HP), SP (+0x08), 0 (+0x0C), a state word (+0x10: `0x80000` = down in this fight), level (+0x14, the table's), 0 (+0x18), the id again (+0x1C).
  Found by following one shadow's HP: 214 at the start, 31 after hits (about a fifth of the bar on screen), 0 at the kill; the record had no counting numbers
  around it. The two header words were the same on both shadows' records and not on small-number data that fits the rest by chance (a 25 HP row in the field).
- **After the fight** the records stay in the heap: HP 0 and the state word cleared. A record counts as of the fight on screen while its HP is above 0 or it is
  marked down, and (with the table's signals, below) while a fight is on: an escaped fight's enemies keep their HP but are not listed.
- Search: the Scudo heap only (`/proc/self/maps` `[anon:scudo:`; the guest block and the modules hold tables that fit by chance), every 4 s over all of it and
  every 250 ms over the heap mappings the last units were in (each fight's records came from the same pool, `0x7220...` in both fights seen), so a new fight shows
  within a quarter second; each search replaces the list (up to 16). The records found are read again at each refresh.
- Output: snapshot lines `battle_ids=<id>,...` and `battle_hp=<hp>,...` (address order); a log line `battle guide: units [...] <addr> id HP cur/max; (records of
  the shape with other header words: <n>) at <CLOCK_REALTIME>` when the set changes. A non-zero count there would mean an enemy kind with other header words.
- Checked on the Thor: field (Tartarus entrance) shows nothing; a fight with two shadows lists both with their HP; the page leaves after the fight.
- **Wrong turns, for the record:** two earlier shapes (`id / max HP +0x4C / HP +0x84 / level +0x108`, then `id -0x30 / HP / max +0x130 / level +0x184`) were
  runs of counting numbers that held the right values by chance: a value with n-1 / n+1 beside it is a lookup table, not a unit. The first table-based finder
  (`btlfind`) matched ~250,000 layouts. Methods that worked: the scanner (`peanuts/scan.txt` in the app's external files: `new u32 <max HP>`, a hit,
  `next < <max HP>`), then `memdump` around the few values that fit the HP bar, checking the neighbours for counting runs.
- Diagnostics kept: control lines `btlfind <enemies.tsv> <out> [min HP]` (layout statistics) and `btlunits <file>` (each listed unit's first 0x200 bytes).

### The page (`dev.peanuts.guide.BattleGuide`, in `GuideStage`)
- Only the fight on screen: one card per enemy (×2 for two of the same), its name and level, a bar per unit with current / max HP (green, yellow under half,
  red under a fifth; updated in place), and the ten elements in the order Slash, Strike, Pierce, Fire, Ice, Elec, Wind, Light, Dark, Almighty: a disc in the
  element's colour with a symbol drawn here (blade, burst, arrow, flame, snowflake, bolt, gusts, sun, crescent, star; no art of the game's), a ring and a word
  under it for anything but neutral (WEAK red, RESIST blue, NULL grey, REPEL purple, DRAIN green; neutral a faint dash). Owner: "look good" (2026-12-16).
- GuideStage opens the transition's cover onto it (Transition, below) or, without the signals, slides it in from the right (320 ms) when `battle_ids` appears
  during play; out (260 ms) when it goes. No tabs (owner). The table is read once EnemyTable knows the pack (the bottom screen is made before the game's start sets it: the first page was empty).
- The en name table has about 200 untranslated rows (unused enemies, Japanese names): the page shows only the fight's enemies, which have English names.

### Transition (2026-12-16, read from the game's memory)
- Found with `DM_PN_BTL_TRACE=1` (`peanuts.c` `bt_thread`, diagnostic): every 33 ms each changed u32 of main's data and bss, with CLOCK_REALTIME, beside the
  units' changes and the pad's buttons, into `peanuts/btltrace.tsv` (words that moved 3 times in the first 15 s and any word after 16 changes left out). Three
  fights started by a field strike (the owner over-levelled: the shadows ran), no screen recording.
- **main+0x855c1b4** (u32) is the first word to change after the strike in all three, and changes nowhere else: +1 0.5 to 0.9 s after the attack press
  (2.1 to 3.0 s before the units are in the heap), +1 again when the battle proper starts (0.4 to 2.1 s after the units), nothing at the fight's end. The
  pointer at main+0x85ef778 changes with it each time (the field's own object before the fight and after it, a new one for each step): a scene state.
- **main+0x794d8e0** (u64) is set 0.6 s into the transition and cleared 0.1 to 0.3 s after the fight's end (the units gone): non-zero exactly while a fight is on.
- `enemy_table.py` writes both as `# signal d6c415c3d1ff7149 seq|core main+0x...` rows into `enemies.tsv`; the host takes a row only on that main build
  (`btl_signal`). The snapshot gets `battle_enter` (encounters started: seq moving while no fight is on) and `battle_core`; while core is 0 no unit is listed,
  which ends an escaped fight's page too. After an encounter starts the unit search runs every 50 ms (the whole heap every 1 s) until the units are found.
- The page: `BattleEnter` covers the bottom screen when battle_enter moves (a flash, the navy ground in from the right behind a red edge, BATTLE, red strokes
  while the fight loads; drawn here, nothing of the game's), and splits open along its slant onto the enemies when their units are listed. A cover with no
  fight behind it (core not set in 1.8 s, or no units in 9 s) fades. GuideStage reads the snapshot every 50 ms. Owner, on the Thor: "look good".
- Cost of the trace: it compares about 41 MB every 33 ms; leave it off outside such a search.

### The cover starts on core (2026-12-21)
- The owner saw the cover on a social link rank-up, entering the Velvet Room and fusion: seq moves on any scene step. A run on the Thor with core logged
  ("battle guide: a fight is on/over (core)") and the scene object at main+0x85ef778 logged at each step: core came on 0.61 to 0.62 s after the step in the
  three field fights, in none of the four other steps, and in an ambush with no step at all (the enemies' units 1.3 s later). The scene object is a stack
  node (its first word the node below it); its type word (low 32 bits of +0x20: 0x30103, 0x28003, 0x28103, 0x30003) is the same for fights and other
  screens, so nothing there tells a fight at the step itself.
- GuideStage now starts the cover when battle_core turns on (an ambush too) and fades it when core goes off; battle_enter is no longer used by the page.
  Checked by the owner on the Thor with the first version (seq, then core within 3 s): the cover showed in fights only.

### Open
- The phone has not made the table itself yet (`enemies.tsv` was pushed from the Mac, the signal rows added by hand); a fight the shadow starts (an ambush) and
  set fights were not in the trace; a scene change other than a fight that moves seq would show the cover for up to 1.8 s (none seen); the CPU cost of the
  full search not measured.
- Enemies with the same name and different stats (areas, Monad) are separate rows.

## 1.0.0 defaults (2026-12-15)

The owner's AYN Thor settings on 2026-12-15 are 1.0.0's defaults (game.tsv): Graphics as recommended before (Scene resolution 67 %, TAA upscaling, Shadows
Low, Textures Lowest, Post effects Reduced, View distance Shortest, compute wait, buffer-image sweep), and from the Thor's own choices a 60 fps cap
(`recommend any fps_cap=60`), Console mode handheld (`screen_mode always`), soft textures (`tex_soft on`; the Thor had `DM_VK_TEX_SOFT` on in its
advanced fixes) and Turnip where it is installed (`recommend any driver=18`). The Prepare list has the Thor's captures to that day (1,611 keys).

## 1.1.0 (2026-12-16)

The battle guide (above) and its transition cover; the Prepare list with the Thor's captures to that day (1,749 keys, 138 new). The recommended options did
not change, so `OptionReset.EPOCH` stays 2.

## 1.1.1 (2026-12-16)

The in-game App update works (it failed in 1.0.0 and 1.1.0: the game's process was refused as "a game runs", then as "a build runs" while the live
shader builder worked): App update is on the menu's main page, asks "Update and restart the game?", installs, and the game starts again. Players of 1.0.0
and 1.1.0 install 1.1.1 by hand once. No new shader captures since 1.1.0 (the Prepare list stays at 1,749 keys); `OptionReset.EPOCH` stays 2.

## 1.1.2 (2026-12-17)

Prepare works for a .nup picked without All files access (GitHub issues 3 and 4: "The game file cannot be found" at once). Such a file has a stand-in
path in app storage where nothing exists; Prepare's checks asked whether that path exists. Checked on the Thor with All files access denied, no card and
no pack: Prepare ran from the picked file. Prepare list and options unchanged.

## 1.1.4 (2026-12-19)

- Other apps' music and videos keep playing during the game (owner): `PeanutsPrefs.MIX_AUDIO_DEFAULT = BuildConfig.SOLO`, so the one-game app asks for no audio
  focus by default; a phone call still interrupts the game's sound through the audio mode. The game menu's Audio › Other apps' sound switches it live
  (`GameActivity.audioShare`). Installed on the Thor; not yet tried with music playing.
- App update reads the downloaded APK again (size and SHA-256 against the release's digest, `ApkDownload.verify`) right before Android's installer gets it; a mismatch
  deletes it and the game menu asks "Download the update again?". Not run on the device.
- Issue 7 (Snapdragon 685 / SM6225): SIGILL on `CASA` in sdk at `nnosInitialize`; the game's code needs ARMv8.1 atomics, so Cortex-A53/A73-only phones cannot run it.
Prepare list unchanged (1,750 keys). Options unchanged (`OptionReset.EPOCH` 2).

## 1.1.3 (2026-12-17)

Fixes from a code review (all built and installed on the Thor; not yet tried on the device):
- A one-game build keeps only the picked file's card: a card of a moved file stayed first and Prepare asked for the file again (`GameFilePick.otherFiles`).
- The battle guide's host side looks for `enemies.tsv` every 5 s while it is missing (`peanuts.c btl_poll`): the table the phone makes during a new player's first
  run is taken then, not at the next start.
- The live shader builder counts only the library the game reads (`v-<DMSH_VK_CHAIN>`) and live libraries of its version or ABI (`live_shaders.py`): a key only an
  older version's library held was taken as present.
- A side-menu Import save that cannot be applied at start is told (a toast and the side menu's next open), not only logged.
- Added shader libraries no longer stop at 40 in a run (`vka_shader.c`: blocks of 64, limit 4,096).
Prepare list 1,750 keys (one new capture). Options unchanged (`OptionReset.EPOCH` 2).

## Over-bright scene after a save load (open, 2026-12-17, AYN Thor, Turnip v27.0.0-R4)

Seen 3 times, at Tartarus: Entrance, sometimes after loading a save: a white-green haze, large bloom blobs on the lamps, the protagonist glowing. It stays until an area
change (teleport away and back). Not a missing shader (no red lines, no captures). Measured live in the bad state (`DM_VK_IMG_DUMP`, `DM_VK_RT_LOG`, `DM_VK_DISPATCH_SKIP`), then
after a teleport:

- The scene colour of the G-buffer pass (1288x724 RGBA16F at 67 %, its c0) is already wrong: median 0.124 (healthy 0.113), p99 449 (5.6), max 21,248 (182). 4,715 texels
  above 1000, 4,696 of them green-dominant (blue at most 0.03), all in rows 418-479. The TAA upsampling (`48613c29ab1fbb62`) and bloom (960x540, max 1,504 vs 0.9) only
  carry it. Not a global scale, so not exposure or pre-exposure: the tonemapper's 1x1 exposure image (0.6, 0.6, 1.0, 1.2) is the same in both states.
- Skipping the compute dispatch `84791510b7baadb9` (81x46 groups over the scene) leaves the hot texels.
- Lead (a second opinion, checked): the G-buffer materials (`f245be5abd12fc53`, `83c449fec552a1e8`, ...) read eight 1280x15x5 volumes (one B10G11R11 float, six RGBA8,
  one R8) and a 32x48x16 RGBA8_UINT one: Unreal's volumetric lightmap (brick atlas and indirection), rebuilt per area load and added to scene colour in the base pass.
  Healthy, the float volume is nearly all zero (`DM_VK_TEX_STATS`). No bad-state copy of them yet: `DM_VK_IMG_DUMP` copies only slice 0 of a 3D image.
- Next occurrence, before the area changes: `DM_VK_TEX_STATS=f245be5abd12fc53,83c449fec552a1e8` with `DM_VK_TEX_STATS_DRAWS=8` (whole volumes, live) against the
  healthy lines; if a volume is wrong, compare the GPU copy with its guest storage (wrong only on the GPU: a host upload bug); if all are right, the constants
  (`DM_VK_UB_DEFER=0`, `DM_VK_UB_DEFER_OUTSIDE=0` live as a test). The captures and a capture-and-compare script are kept in the work folder (`<work dir>/flare`).

### Seen again, 2026-12-21: the dorm lounge (6/22 evening), much stronger; the lighting volume found

- Bad (`work/flare/bad-2`, kept local): the whole frame white-green. Scene colour (1288x724 RGBA16F, c0 of the G-buffer pass) max 60,192, p99 22,528, 69,097
  texels above 1000 (December: 4,715). Bloom 960x540 max 54,272.
- The two G-buffer shaders (`f245be5abd12fc53`, `83c449fec552a1e8`) read eight 265x5x5 volumes here (Tartarus: 1280x15x5). Seven are 8-bit (format 0x25 and 0x1),
  the same in both states. The float one (format 0x3f, binding 268 / 270, texture ID 4486, serial 287775) held max 65,024 (x and y), 64,512 (z) and 10 NaN in
  the bad state; after leaving the lounge and coming back (`work/flare/good-2`, serial 1456521) max 1, no NaN, and the scene colour max 4.9. Only a float
  volume can show the damage: the 8-bit ones cannot go above 1.
- The volume is `gpu_owned 1 track 0`: the port did not take it from the game's memory but from a GPU write (a copy or a dispatch) at the area's load. So the
  wrong values come from that fill, once per area; the next area load fills it again (the flare goes away). Nothing red in the run's log.
- Next: log the GPU writes into 3D textures of format 0x3f during an area load (the copy or dispatch, its source and the source's statistics), then catch a
  bad load. Capture: `sh work/flare/capture.sh <label>` (its volume filter now takes every 3D texture; `GOOD=work/flare/good-2` compares with the lounge).
- The town map, the same session (2026-12-21): hot spots on the dorm (green) and near the station (red-orange); scene colour max 17,952, 1,189 texels above
  1000 (`work/flare/map-1`). Closed and opened again: max 29.2, none above 100 (`work/flare/map-2`). The map draws neither G-buffer shader above, so the bad
  input there is another one; the pattern is the same: wrong at one load, right at the next. The load-time logging should cover every GPU-filled float
  texture a load makes, not only the lounge's volume.
- Third time, the lounge again (`work/flare/bad-3`, blue-white this time): the same volume, 270x5x5 now. It is not RGBA16F: the image is
  VK_FORMAT_B10G11R11_UFLOAT_PACK32 (NVN 0x3f), so 65,024 / 64,512 are the 11- and 10-bit floats' largest values. The GPU copy of slice 0 (`DM_VK_IMG_DUMP=270x5`
  with a ctl screenshot): 84 texels with random bits (huge values, inf, NaN), **all in row 0, x 0 to 169**: the image's first ~680 bytes in linear order;
  rows 1-4 clean, 1,222 of 1,350 words zero as in a healthy one. Linear, not in block-linear GOB squares, so the lead is the fill copy's source: a buffer whose
  first bytes the host had not brought up to date when the copy ran (a race; right at the next load). Next: log the copy into these volumes (its source
  buffer, offset, and the bytes copied) and compare with guest memory a moment later.

### Found and fixed, 2026-12-21 (1.1.5)

- How the game builds an area's lighting: a buffer → 3D texture copy fills the area's brick volume (B10G11R11 and RGBA8 Nx5x5) from a staging buffer, then
  a compute pass (`d069f23e32b4bef4`, one group per brick; once `164198d40c7ebef4`) writes the final volumes as storage images, reading the copied bricks through
  texture handles in a 96-byte storage buffer (the pool). The G-buffer shaders sample the final volumes.
- Three ways it went wrong, each until the area was loaded again:
  1. The staging buffer is rewritten within ~30 frames; the GPU read it when the submission ran, after the game's next upload had begun (`DM_VK_B2T_SNAP`:
     the source clean at the replay, NaN 30 presents later). Fix: `DM_VK_B2T_NOW` (now default 1) copies the source at the replay.
  2. The copy makes the source texture after this submission's pool slots were written, so its slot named the null view for the compute pass that reads it
     in the same submission (a one-shot pass: the next submission's rewrite is too late). Seen as a final volume with no computed lighting (the mall, blue 0:
     a green tint). Fix: `DM_VK_B2T_SLOTS` (default 1) rewrites the slots of a 3D texture at its buffer copy (`vka_tex_slots_now`). Second opinion
     (another model) suggested it; a run after it had healthy area volumes.
  3. The final volumes are made at the compute pass's binding with their first content from their storage (ST_FILL): reused memory, junk and NaN, and the
     bricks the pass does not write keep it (the shared 1280x20x5 atlas holds 1,024 bricks, the area's source 768). Fix: `DM_VK_STORE_ZERO3D` (default 1) starts
     a 3D texture whose first use is a shader image as zeros, unless the CPU wrote it.
- The diagnostics used (`DM_VK_B2T_SNAP=122`: copy sources at the replay and 30 presents later, each volume build's bindings and handles with their pool slots,
  every content event of those volumes) stay in the code, off.
- Frame rate cap 40 and 45 ran at 30: the host wrote t.MaxFPS 40 but left rhi.SyncInterval at the game's 2 (whole 60 Hz vsyncs only). Now the interval is held
  at 1 and the host's frame limiter paces the cap (`DM_FPS_FREE_INTERVAL`, default 1): t.MaxFPS alone let the game run 50 fps. Checked on the Thor: 40 ran 40.
