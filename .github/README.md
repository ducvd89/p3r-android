<p align="center"><a href="https://paypal.me/Ducvd89"><img src="donate/buy-me-a-claude-token.svg" alt="Buy me a Claude token" height="48"></a></p>

<h1 align="center">P3R-Android</h1>

<p align="center">
  <b>Persona 3 Reload on Android</b>, for Snapdragon (Adreno) phones and handhelds.<br>Tested on the AYN Thor only. Experimental.
</p>

<p align="center">
  <a href="https://github.com/ducvd89/p3r-android/releases/latest"><img src="https://img.shields.io/github/v/release/ducvd89/p3r-android?label=download&color=14305c" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Android-12%2B-3ddc84?logo=android&logoColor=white" alt="Android 12+">
  <img src="https://img.shields.io/badge/GPU-Adreno%20740%20(tested)-d6a64a" alt="Adreno 740 tested">
  <a href="../LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="GPL-3.0-or-later"></a>
</p>

A native port of the Nintendo Switch 2 release of Persona 3 Reload (title `040091C0232EE000`, update `v262144`), not an emulator. The game's own ARM64 code runs on the phone, the system services it calls are replaced by native code, and its graphics are replayed on Vulkan.

**You need your own copy of the game.** This repository contains no game files, keys or shader libraries, and does not explain how to obtain them.

> **New in 1.1.5**: the over-bright scene after some area loads (the whole picture red, green, yellow or white until you left the area) is fixed, the 40 and 45 fps caps run at 40 and 45 instead of 30, and the battle animation on the bottom screen shows in fights only.
>
> **New in 1.1.4**: your music and videos keep playing during the game (game menu, Audio › Other apps' sound), and App update checks the download's SHA-256 again before installing it, offering to download it again if it does not match.

## Requirements

- An arm64 Android 12+ device with an Adreno GPU. Only the AYN Thor (Snapdragon 8 Gen 2, Adreno 740, 16 GB RAM) has been tested.
- Your game as a `.nup` game package, made from your own copy with update `v262144`.

## Install and play

1. Install the APK from [Releases](https://github.com/ducvd89/p3r-android/releases/latest). To update, install over the old version, or use **App update** in the in-game menu (1.1.1 and later).
2. At the first start, pick your `.nup`.
3. Let **Prepare** finish (it takes a while the first time), then the game starts.
4. Keep **Free unused buffer images** on (the default). Without it the game slows to about 11 FPS within minutes.

## Features

- **Shaders built on the phone**: shaders the game meets for the first time are built in the background and picked up live.
- **Graphics options in the game menu**, applied live: Scene resolution (85, 75, 67 or 50 percent, upscaled with TAA), Shadows, Textures, Post effects and View distance. The defaults are the Thor's settings (67%, about 29 FPS in the school).
- **Day-by-day guide**: import your own JSON guide file (PowerPyx-style schedules work too) and read it on the bottom screen or over the game. It follows the in-game date. No guide is included.
- **Battle guide**: during a fight the bottom screen shows each enemy's level, HP and how it takes every element, read from your own game file.
- **Frame generation (Bloodframe)**: Lossless Scaling with your own `Lossless.dll`, or the MAKO-FG model. Not tested with this game yet.
- **Turnip GPU driver** included and installed on the first start.

## Known issues

- The intro cannot be skipped.
- A new area stutters on the first visit while its shaders are built.
- Other devices and the phone's own Qualcomm driver are untested.

Report problems in [Issues](https://github.com/ducvd89/p3r-android/issues) with your device, driver, steps and, if you can, `adb logcat`. Never attach game files, `.nup` files, keys or shader libraries.

## Build

With JDK 21 and the Android SDK and NDK:

```bash
cd android/app
./gradlew apk -PnxApp=peanuts -PnxAppId=p3r -PnxPackage=com.cid.p3r \
  -PnxLabel="Persona 3 Reload" -PnxGames=040091C0232EE000 -PnxIcon=p3r -PnxVersion=1.1.5 -PnxSolo=true -PnxUpdateRepo=ducvd89/p3r-android \
  -PnxPackStage=<on-device packer stage> -PnxBloodframe=<bloodframe pack>
```

The packer stage comes from `android/ondevice/build.sh <work dir> all`, then `peanuts/scripts/ondevice-stage.sh <work dir> zbic`. The Bloodframe pack is [ducvd89/bloodframe](https://github.com/ducvd89/bloodframe) built for Android. The APK lands in `android/app/out/`. The game's technical notes are in [dm/games/040091C0232EE000/README.md](../dm/games/040091C0232EE000/README.md).

## Credits and licence

Contains code from Peanuts Native, Banana Native and [nxnative](https://github.com/seedds/nxnative), and is not affiliated with those projects. Also uses Swap2-Native contributors' work, EddizEge's file-backed memory pools, [Ryujinx](https://github.com/Ryujinx/Ryujinx)'s shader translator, [Eden](https://git.eden-emu.dev/eden-emu/eden), [Mesa](https://gitlab.freedesktop.org/mesa/mesa) Turnip, [libadrenotools](https://github.com/bylaws/libadrenotools), [Snapdragon GSR](https://github.com/SnapdragonStudios/snapdragon-gsr), [AMD FidelityFX](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK), [lsfg-vk](https://github.com/PancakeTAS/lsfg-vk), MAKO FG by Eugenio Segala and [ooz](https://github.com/powzix/ooz). Full list: [android/NOTICE.md](../android/NOTICE.md) and [dm/third_party/README.md](../dm/third_party/README.md).

Licensed [GPL-3.0-or-later](../LICENSE). MIT-derived code keeps its notice ([LICENSE-MIT](../LICENSE-MIT)) and third-party components keep their own licences. The APK includes the MAKO-FG model (CC BY-NC 4.0), so **the APK may not be used commercially**. Not affiliated with ATLUS, SEGA, Nintendo, Qualcomm, Valve or the developers of Lossless Scaling.
