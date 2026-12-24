# legacy/dm/third_party: third-party code

This is code written by others, shipped with the repository so there is nothing to download. Each component keeps its original license, and the license file sits in its own directory.

| Directory | What it is | Version and changes | Where it is used | License file |
|---|---|---|---|---|
| `fidelityfx-fsr1/` | AMD FidelityFX Super Resolution 1: the GPU headers `ffx_a.h` and `ffx_fsr1.h` (EASU upscaling and RCAS sharpening) | v1.0.2 (upstream commit `a21ffb8f6c`), unmodified | Android: the present's FSR 1 upscale, `DM_VK_FSR=1` (`crates/p3r-host/src/gfx/present/`) | `fidelityfx-fsr1/LICENSE.txt` (MIT) |
| `fonts/` | Noto Sans Regular (static hinted TrueType), subset to Latin, Greek, Cyrillic and common punctuation and symbols, 337,344 bytes: the stand-in for the shared fonts | NotoSans-v2.015, subset with `pyftsubset` (command and sha256 in `fonts/README.md`) | Android: the host serves it for the shared-font types when the phone's fonts do not fit (`crates/p3r-host/src/sdk/fonts.rs`, `DM_FONT_DIR`); the APK carries it in its assets | `fonts/OFL.txt` (SIL OFL 1.1) |
| `libadrenotools/` | libadrenotools (custom Adreno GPU driver loading) with liblinkernsbypass in `lib/linkernsbypass/`: the driver loader and its two hook libraries | Eden's `8ba23b42d7` (linkernsbypass `aa3975893d`), the files listed in `libadrenotools/README.md`; one addition in `src/hook/main_hook.c` (a no-op `AIBinder_Class_setTransactionCodeToFunctionNameMap` stub, see that README) | Android: `DM_VK_DRIVER` loads a custom Vulkan driver such as Turnip (`dm/gfx/vk_android/vka_driver.c`, android/README.md "Custom GPU drivers") | `libadrenotools/LICENSE` and `libadrenotools/lib/linkernsbypass/LICENSE` (BSD 2-Clause) |
| `vulkan-headers/` | The Vulkan C headers: `vulkan_core.h`, `vk_platform.h`, `vulkan_vi.h` and the `vk_video/` headers they include | Vulkan-Headers 1.4.363, unmodified | The C check of the Rust Vulkan layouts (`native/abi_check.c`) | `vulkan-headers/LICENSE.md` (Apache-2.0 or MIT, your choice) |
| `zstd/` | Zstandard's decompressor as one file, `zstddeclib.c` (zstd's own single-file decoder build) | v1.5.6, unmodified | Android: the Vulkan replay decompresses the shader library's SPIR-V modules (`crates/p3r-host/src/gfx/shader/`) | `zstd/LICENSE` (BSD) |

Each folder's README.md records where it came from. The FSR 3.1, GSR and FSR 1 passes are compiled SPIR-V in `crates/p3r-host/src/gfx`; their licences, and those of code ported to Rust (nxnative, Ryujinx's translator, Eden's pacer, deko3d's texture layout), are in `licenses/`.
