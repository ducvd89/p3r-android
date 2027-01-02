<p align="center"><a href="https://paypal.me/Ducvd89"><img src=".github/donate/buy-me-a-claude-token.svg" alt="Buy me a Claude token" height="48"></a></p>

<h1 align="center">P3R-Android</h1>

<p align="center">
  <b>Persona 3 Reload on Android</b>, for Snapdragon (Adreno) phones and handhelds.<br>Written in Rust. Tested on the AYN Thor and AYANEO Pocket DMG. Experimental.
</p>

<p align="center">
  <a href="https://github.com/ducvd89/p3r-android/releases/latest"><img src="https://img.shields.io/github/v/release/ducvd89/p3r-android?label=download&color=14305c" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Android-12%2B-3ddc84?logo=android&logoColor=white" alt="Android 12+">
  <img src="https://img.shields.io/badge/GPU-Adreno%20740%20(tested)-d6a64a" alt="Adreno 740 tested">
  <img src="https://img.shields.io/badge/Rust-orange?logo=rust" alt="Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="GPL-3.0-or-later"></a>
</p>

A native port of the Nintendo Switch 2 version of Persona 3 Reload, not an emulator: the game's own ARM64 code runs on the phone, the system services it calls are replaced by native code, and its graphics are drawn with Vulkan.

**You need your own copy of the game.** There are no game files, keys or shader libraries here, and no help with getting them.

<p align="center">
  <img src=".github/screenshots/pocket-dmg.jpg" alt="Persona 3 Reload on the AYANEO Pocket DMG with Vietnamese dialogue and the day-by-day guide" width="400">
</p>

## New in 1.5.0

- **A map on the second screen**, live, in town and in Tartarus. Drag it, or zoom with two fingers.
- **The side menu has the game's look** and is in the language you choose for the game.

**1.4.1**

- **Starts at the title**, with steadier floors and walls and new graphics options.

Everything else is in the [release notes](https://github.com/ducvd89/p3r-android/releases). The code before the rewrite (up to 1.1.5) is on the [`legacy`](https://github.com/ducvd89/p3r-android/tree/legacy) branch.

## What you need

- An arm64 device with Android 12 or newer, an Adreno GPU and a processor with ARMv8.1 atomics (Snapdragon 845 or newer). Tested on the AYN Thor (Snapdragon 8 Gen 2, Adreno 740, 16 GB RAM) and the AYANEO Pocket DMG (Snapdragon G3x Gen 2, 12 GB RAM).
- Your game as a `.nup` package, made from your own copy (title `040091C0232EE000`) with update `v262144`.

## Install

1. Install the APK from [Releases](https://github.com/ducvd89/p3r-android/releases/latest).
2. Start the app, choose the game's language and pick your `.nup`.
3. Wait for **Prepare**. The game then starts by itself.

**Updating:** install over the old version, or use **App update** in the game menu. Do not uninstall, that deletes your saves. An update may run Prepare once more.

**Game menu:** swipe in from the right edge, or press Back.

## Features

- **Game language**: English, Japanese, German, Spanish, French, Italian, Polish, Portuguese, Russian, Turkish, Korean, Simplified and Traditional Chinese, and Vietnamese by [Tổ Mèo Cam](https://tomeocam.vn/). The game restarts for a new one; the side menu follows at once.
- **Output resolution**: Native fills your screen, whatever its shape; or 1080p, 720p and 480p.
- **Graphics options** that apply while you play: scene resolution, upscaler (TAA upscaling, GSR 2 or FSR 3.1), shadows, light on smoke and glass, textures, post effects and view distance.
- **Frame generation**: Lossless Scaling (LSFG 3.1 or 4.0) with your own `Lossless.dll`, or the MAKO-FG model. Experimental.
- **PC saves**: bring a save over from the PC version, or upload one to your Steam Cloud. Saves are converted both ways, and what is replaced is kept as a backup.
- **Save folder**: a copy of your saves in a folder you choose, updated after each save. Saves changed there, for example by a sync app, are used at the next start.
- **Day-by-day guide** on the second screen or over the game. It follows the game's date. Second screen › **Prepare the guide** downloads [PowerPyx's walkthrough](https://www.powerpyx.com/persona-3-reload-100-walkthrough/) by Monomaru and keeps it on your device only; or import your own JSON guide file. None is included.
- **Map** on the second screen: where you are, which way you face and where you walked, with the game's own map pictures, made once from your game file.
- **Battle guide** on the second screen or over the game: each enemy's HP and weaknesses, read from your own game file. It needs no day-by-day guide.
- **Shaders built on the phone**: the ones the game meets for the first time are built while you play.
- **Turnip GPU driver** included; you can install others from the menu.

## PC saves and Steam

Everything is in the game menu under **Steam and PC saves**.

**From the PC to Android**

1. Open **Import a PC save**.
2. Sign in to Steam to choose from your Steam Cloud, or choose a `SaveData*.sav` file. On the PC the files are in `%AppData%\SEGA\P3R\Steam`, in the folder with a number.
3. Pick a slot. The game restarts, and you load the save from the title menu.

**From Android to the PC**

1. Close the game on the PC and open **Upload a save to Steam**.
2. Choose a save, sign in and choose the PC slot. Your Steam account needs Persona 3 Reload in its library.
3. If your PC does not have all the DLC this save uses, choose **Leave out DLC**. The save then loads there, without the DLC personas.
4. Start the game on the PC through Steam and load that slot. If Steam reports a conflict, choose the cloud saves.

You sign in by scanning a QR code with the Steam app; this app never sees your password. When you leave, it signs out, unless you turn on **Stay signed in to Steam**. Then the sign-in is kept on your device. This connection is not made or approved by Valve, so use it at your own risk. Where Steam is blocked, import from a file.

If the graphics are glitched right after loading a save from the other version, go to another area once.

## Save folder

Game menu › App & save data › **Save folder**. The app can reach only the folder you pick. The game still saves in the app, and the folder gets a copy a moment later.

- Close the game before you change saves in the folder. They are taken at the next start, with a backup of the ones before.
- If the saves changed in both places, the game asks which ones to use.
- If the folder is missing, the game starts with the saves in the app.

## Known issues

- The floor at the entrance of Tartarus can flash. Go to another area and come back.
- Rarely, the floor near the camera shows a checkerboard of brighter squares after an area loads. Leave the area and come back.
- In Vietnamese, movies and a few settings texts stay in English.
- A new area can stutter on the first visit while its shaders are built.
- With Native output, the load and save screens have a small dark step at the top right, and on wide phones a menu panel may stop short of the screen's edge.
- Android can still close the game during a long sleep. Save first.
- Other devices, and the phone's own Qualcomm driver, are untested.

Report problems in [Issues](https://github.com/ducvd89/p3r-android/issues) with your device, GPU driver and what you did. Never attach game files, `.nup` files, saves, keys or shader libraries.

## Build it yourself

You need Rust with the `aarch64-linux-android` target, JDK 21, and the Android SDK with NDK 28.2 and CMake.

```bash
cargo test --workspace
tools/app/build.sh 1.5.0 p3r-android.apk
```

Two parts are not in this repository: the [Bloodframe](https://github.com/ducvd89/bloodframe) pack for Android, and `libSPIRV-Tools-shared.so` from the NDK's SPIRV-Tools sources. [tools/app/README.md](tools/app/README.md) and `tools/app/stage.sh` say where they go.

| Folder | What is in it |
|---|---|
| `crates/p3r-host` | the engine under the game: system services, graphics, sound, input |
| `crates/p3r-shader` | the shader translator |
| `crates/p3r-pack` | Prepare: turns your game file into what the phone runs |
| `crates/p3r-app` | the app's logic: settings, saves, guide, updates |
| `legacy/android/app` | the thin Java layer Android needs |
| `legacy/dm/games/040091C0232EE000` | what is only about this game, with [technical notes](legacy/dm/games/040091C0232EE000/README.md) |

## Credits and licence

**Vietnamese translation: [Tổ Mèo Cam](https://tomeocam.vn/)** ([their page for this game](https://tomeocam.vn/game/persona-3-reload/)), used with their permission. It stays theirs and is not under the GPL: see [translations/README.md](translations/README.md).

Ported to Rust from Peanuts Native, Banana Native and [nxnative](https://github.com/seedds/nxnative), and not affiliated with those projects. Also uses work from Swap2-Native's contributors, EddizEge's file-backed memory pools, [Ryujinx](https://github.com/Ryujinx/Ryujinx)'s shader translator, [Eden](https://git.eden-emu.dev/eden-emu/eden), [Mesa](https://gitlab.freedesktop.org/mesa/mesa) Turnip, [libadrenotools](https://github.com/bylaws/libadrenotools), [Snapdragon GSR](https://github.com/SnapdragonStudios/snapdragon-gsr), [AMD FidelityFX](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK), [lsfg-vk](https://github.com/PancakeTAS/lsfg-vk) and MAKO FG by Eugenio Segala. Full list: [licenses/README.txt](licenses/README.txt) and [legacy/dm/third_party/README.md](legacy/dm/third_party/README.md).

Licensed [GPL-3.0-or-later](LICENSE). MIT-derived code keeps its notice ([LICENSE-MIT](LICENSE-MIT)) and third-party parts keep their own licences. The APK includes the MAKO-FG model (CC BY-NC 4.0), so **the APK may not be used commercially**. Not affiliated with ATLUS, SEGA, Nintendo, Qualcomm, Valve or the developers of Lossless Scaling.
