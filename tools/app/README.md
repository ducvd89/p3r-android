# Building the app

    tools/app/build.sh <version> <out.apk>

`stage.sh` builds the native libraries and gathers what the APK carries into `build/app` (its head names the folders that are not in this repository); Gradle packs it. `natives.sh` checks that every `native` method has its Rust function and the other way round.

Not in this repository, both looked for in `../work` unless the variable says otherwise:

| Variable | What |
|---|---|
| `P3R_BLOODFRAME` | the frame generation pack: `jni/arm64-v8a/*.so` (libbloodframe.so and the NDK's libc++_shared.so) and `assets/` (the MAKO-FG model and the licences) |
| `P3R_SPIRV` | `libSPIRV-Tools-shared.so` for arm64 Android, which checks the shaders the phone builds |
| `P3R_KEY` | the folder with the release key; without it the APK gets the debug signature |

`P3R_DEBUG=1` makes a test build whose private files adb can read. Never publish one.
