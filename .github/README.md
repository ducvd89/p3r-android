<p align="center"><a href="https://paypal.me/Ducvd89"><img src="donate/buy-me-a-claude-token.svg" alt="Buy me a Claude token" height="48"></a></p>

<h1 align="center">P3R-Android</h1>

<p align="center">
  <b>Persona 3 Reload on Android</b>, for Snapdragon (Adreno) phones and handhelds.<br>Tested on the AYN Thor only. Experimental.
</p>

<p align="center">
  <a href="https://github.com/ducvd89/p3r-android/releases/latest"><img src="https://img.shields.io/github/v/release/ducvd89/p3r-android?label=download&color=14305c" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Android-12%2B-3ddc84?logo=android&logoColor=white" alt="Android 12+">
  <img src="https://img.shields.io/badge/GPU-Adreno%20740%20(tested)-d6a64a" alt="Adreno 740 tested">
  <a href="../COPYING"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="GPL-3.0-or-later"></a>
</p>

A port of the Nintendo Switch 2 release of Persona 3 Reload (title `040091C0232EE000`, update `v262144`), not an emulator. It is built on [Peanuts Native](https://github.com/igawa6/peanuts-native): the game's own ARM64 code runs on the phone, the system services it calls are replaced by native code, and its NVN graphics are replayed on Vulkan. **You need your own copy of the game.** This repository contains no game files, no keys and no shader libraries, and does not explain how to obtain them.

> **New in 1.1.2** — Prepare works when the game file is picked without "All files access" (it stopped at once with "The game file cannot be found").
>
> **New in 1.1.1** — App update works from inside the game: it is on the in-game menu's main page, asks "Update and restart the game?", installs, and starts the game again. **On 1.0.0 or 1.1.0, install 1.1.1 by hand once** from [Releases](https://github.com/ducvd89/p3r-android/releases/latest): their own update button cannot install it.
>
> **New in 1.1.0** — A battle guide on the bottom screen: when a fight starts, the screen switches to the enemies you face, their HP and how each one takes every element, read from your own game file and the running game. Prepare's list grows to 1,749 shader keys.
>
> **Upgrading** — Install over the previous version and let Prepare finish if it appears. From 1.0.0 your saved options stay as they are. From 0.x the app resets saved game options once to apply the new defaults, including TAA upscaling.

## How to get the game running

1. **Install the APK** from [Releases](https://github.com/ducvd89/p3r-android/releases/latest).
2. **Choose your game file.** At the first start the app asks for the game as a `.nup` file (Peanuts Native's game package) made from **your own copy** of the game, update `v262144`. How a `.nup` is made from your own game is in [Peanuts Native's guide](../README.md#getting-started).
3. **Let it prepare.** The first start prepares the game from your file (this takes a while), then the game starts.
4. **Keep "Free unused buffer images" on** in the game's options. It is on by default (the profile recommends it); without it the game makes about a hundred buffer images a second and slows to about 11 FPS within minutes.

The intro (logos, the caution screen and the opening movies) cannot be skipped yet.

## Features

- **Native game code**: the game's ARM64 code runs directly, no CPU emulation.
- **Shaders built on the phone**: shaders the game meets for the first time are captured, built on the phone in the background every 30 seconds, and picked up live. The first visit to a new area can stutter; later visits can reuse those shaders.
- **Scene resolution**: the game's own Unreal engine draws the 3D scene at 85, 75, 67 or 50 percent and upscales it, while menus and text stay sharp. Applied live.
- **Day-by-day guide**: your own guide file, on the bottom screen or over the game, turning to the current in-game day by itself.
- **Battle guide**: during a fight the bottom screen shows its enemies, their HP and their weaknesses and resistances, from your own game file.
- **Unreal graphics options**: Shadows, Textures, Post effects and View distance presets, applied live.
- **Bloodframe frame generation**: Lossless Scaling (LSFG 3.1, with your own `Lossless.dll`) or the MAKO-FG model. **Not yet tested with this game.**
- **GPU driver included**: Turnip v27.0.0-R4 for Adreno, installed on the first start.

## Devices

| Tested | SoC | GPU | Driver |
|---|---|---|---|
| AYN Thor | Snapdragon 8 Gen 2 | Adreno 740 | Turnip v27.0.0-R4 |

Other Adreno phones and the phone's own Qualcomm driver are untested. Needs Android 12 or newer and an arm64 device. Tested with 16 GB of RAM.

## Settings and performance

Measured on the AYN Thor at 1080p. The game is limited by the GPU; the CPU side takes 9 to 24 ms a frame, depending on the scene.

**Defaults (the Thor's settings):** Shadows Low, Textures Lowest, Post effects Reduced, View distance Shortest, Scene resolution 67%, TAA upscaling, soft textures, handheld mode and a 60 FPS cap. Change them in the game menu's **Graphics** rows; each applies at once.

**Scene resolution** is the biggest saving. Measured standing still in a school corridor with the other defaults:

| Scene resolution | GPU time | FPS |
|---|---|---|
| Default (100%) | 41.2 ms | 23 |
| 85% | not measured | |
| 75% | 33.0 ms | 28 |
| **67%** (default) | 31.7 ms | 29.4 |
| 50% | 27.0 ms | 34.2 |

The other Graphics options, measured in the school entrance hall at full scene resolution (Textures Lowest and View distance Shortest in every row):

| Graphics options | GPU time | FPS |
|---|---|---|
| Shadows Medium, Post effects Reduced | 34.6 ms | 28 |
| Shadows Low, Post effects Reduced | 33.1 ms | 29.5 |
| Shadows Medium, Post effects Minimal | 32.5 ms | 30 |
| Shadows Low, Post effects Minimal | 31.0 ms | 31.6 |

Other options:

- **Free unused buffer images** (on by default): keep it on (see above).
- **Wait for lighting shaders** (on by default): waits for compute shaders before one-time lighting work. Without it the classroom could show a green tint.

## Guide

Open **Second screen** in the in-game menu.

1. **Import a guide file**: a day-by-day guide of your own, as a JSON file. **The app includes no guide**, and this repository has none to download.
2. Choose where to read it: **Bottom screen › Guide** (the Thor's second screen, with a frame rate line on top), or **Guide over the game** with **Guide opacity** (a panel at the top right that steps aside while a menu is open).
3. Play: the page follows the date on the game's HUD (within a minute of loading a save, then as soon as the day changes). ◀ ▶ read other days; **TODAY** goes back to following the game.

Use **Import another guide** to keep several files and switch between them with **Guide**. The app also accepts PowerPyx-style JSON schedules.

The original guide format is a JSON object with `by_date.main`, mapping `"MM-DD"` to a list of entry IDs, and `entries`, mapping each ID to `{ "topic", "blocks": [...] }`. Blocks are `heading`, `paragraph`, `note` (each with `text`), `list` and `ordered_list` (`items`), and `table` (`rows` of cells). A day with no entries shows the last earlier day the guide covers. Optional `game`, `author` and `version` fields name it on the page.

## Battle guide

With **Bottom screen › Guide** chosen, a fight takes over the bottom screen by itself. When the game starts its move into battle, the bottom screen plays a short animation of its own, then opens onto one card per enemy: name, level, an HP bar that follows the fight, and the ten elements marked weak, resist, null, repel or drain. When the fight ends, or you escape, the day's guide comes back.

The enemy table is made once on the phone from **your own game file** (about a minute, the first time a fight needs it). The app and this repository contain none of the game's data. Every affinity is shown, including those not yet revealed in your game.

## Bloodframe

Bloodframe is the frame generation engine ([ducvd89/bloodframe](https://github.com/ducvd89/bloodframe), based on lsfg-vk, MIT), chosen in the frame generation rows of the game menu:

- **Lossless Scaling (LSFG 3.1)**, with the shaders from your own `Lossless.dll`.
- **MAKO-FG (experimental)**: no `Lossless.dll`. The app includes the MAKO-FG model files, unchanged: **MAKO FG by Eugenio Segala**, [CC BY-NC 4.0](https://creativecommons.org/licenses/by-nc/4.0/), non-commercial use only. Because of it, **this APK may not be used commercially.**

Frame generation has not been run with Persona 3 Reload yet: expect problems.

## Known issues

- The intro cannot be skipped.
- The first visit to an area stutters while its shaders are built.
- Only Turnip v27.0.0-R4 on the AYN Thor has been tested.

## Reporting problems

Open an [issue](https://github.com/ducvd89/p3r-android/issues) with your device, the driver, what you did and, if you can, the log (`adb logcat`). Do not attach game files, `.nup` files, keys or shader libraries.

## How it works

```mermaid
flowchart LR
  app["Android app<br>launcher, menu, input, sound"] --> game
  subgraph game["Game process (ARM64)"]
    code["Persona 3 Reload<br>(its own ARM64 code)"] --> hle["Switch system services<br>(native replacements)"] --> nvn["NVN → Vulkan replay<br>Bloodframe"] --> drv["Turnip driver"]
  end
  file["Your game file (.nup)"] --> prep["Prepare on the phone<br>shader translation (Ryujinx's translator)"] --> game
```

The game's shaders are translated to SPIR-V with the shader translation library from Ryujinx. Shaders missing from the prepared library are captured while you play and built on the phone in the background.

## Build

The full source is in this repository. On a Mac or Linux with JDK 21 and the Android SDK and NDK:

```bash
cd android/app
./gradlew apk -PnxApp=peanuts -PnxAppId=p3r -PnxPackage=com.cid.p3r \
  -PnxLabel="Persona 3 Reload" -PnxGames=040091C0232EE000 -PnxIcon=p3r -PnxVersion=1.1.2 -PnxSolo=true -PnxUpdateRepo=ducvd89/p3r-android \
  -PnxPackStage=<on-device packer stage> -PnxBloodframe=<bloodframe pack>
```

- **On-device packer stage**: built from pinned sources with `android/ondevice/build.sh <work dir> all`, then `peanuts/scripts/ondevice-stage.sh <work dir> zbic`.
- **Bloodframe pack**: [ducvd89/bloodframe](https://github.com/ducvd89/bloodframe) built for Android, with the MAKO-FG model files and their licence.

The APK is written to `android/app/out/`. More: [CONTRIBUTING.md](../CONTRIBUTING.md), and the game's own notes in [dm/games/040091C0232EE000/README.md](../dm/games/040091C0232EE000/README.md).

## Credits

[Peanuts Native](https://github.com/igawa6/peanuts-native), Banana Native, [nxnative](https://github.com/seedds/nxnative) by seedds, Swap2-Native contributors, EddizEge (file-backed memory pools), [Ryujinx](https://github.com/Ryujinx/Ryujinx)'s shader translator, [Eden](https://git.eden-emu.dev/eden-emu/eden) (the Lossless Scaling frame generation port and Eden Duo's companion runtime), [Mesa](https://gitlab.freedesktop.org/mesa/mesa) Turnip, [libadrenotools](https://github.com/bylaws/libadrenotools), [Snapdragon GSR](https://github.com/SnapdragonStudios/snapdragon-gsr) (Qualcomm, BSD-3-Clause), [AMD FidelityFX](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK), [lsfg-vk](https://github.com/PancakeTAS/lsfg-vk) by PancakeTAS, MAKO FG by Eugenio Segala, [ooz](https://github.com/powzix/ooz), and the other components listed in [android/NOTICE.md](../android/NOTICE.md) and [dm/third_party/README.md](../dm/third_party/README.md).

Licensed under [GPL-3.0-or-later](../LICENSE). Code that came from nxnative and other MIT sources keeps its MIT notice ([LICENSE-MIT](../LICENSE-MIT)); third-party components keep their own licences ([android/NOTICE.md](../android/NOTICE.md)). The MAKO-FG model in the APK is CC BY-NC 4.0. Not affiliated with ATLUS, SEGA, Nintendo, Qualcomm, Valve or the developers of Lossless Scaling.
