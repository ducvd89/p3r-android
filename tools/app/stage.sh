#!/usr/bin/env bash
# stage.sh: builds the native libraries and puts everything the app carries into build/app (jniLibs, assets). Folders that are not in this repository:
#   P3R_BLOODFRAME  Bloodframe's pack (jni/, assets/)          P3R_SPIRV  libSPIRV-Tools-shared.so for Android
set -euo pipefail
cd "$(dirname "$0")/../.."; . ./env.sh
work="$(cd .. && pwd)/work"; game=040091C0232EE000; tables=legacy/dm/games/$game
spirv="${P3R_SPIRV:-$work/ondevice/spvtools/libSPIRV-Tools-shared.so}"
bloodframe="${P3R_BLOODFRAME:-$work/bloodframe-pack-2.1}"

"$CARGO" build --offline --profile pack --target aarch64-linux-android -p p3r-app
./build.sh nxhost nxadreno hook_impl main_hook

out=build/app; libs=$out/jniLibs/arm64-v8a; assets=$out/assets; old=$out.old
if [ -d $out ]; then mv $out "$old.$$"; fi
mkdir -p $libs $assets/p3r/profile $assets/p3r/plans $assets/p3r/translations $assets/fonts $assets/licenses
for l in "build/$(basename "$PWD")"/lib{nxhost,nxadreno,hook_impl,main_hook}.so target/aarch64-linux-android/pack/libp3rapp.so "$spirv" "$bloodframe"/jni/arm64-v8a/*.so; do
  "$LLVM_BIN/llvm-strip" --strip-unneeded -o "$libs/$(basename "$l")" "$l"
done
cp $tables/*.tsv $assets/p3r/profile/
cp $tables/plans/*.plan $assets/p3r/plans/
cp translations/*.bin $assets/p3r/translations/
cp translations/README.md $assets/licenses/Vietnamese-translation.txt
cp legacy/dm/third_party/fonts/{NotoSans-Regular-subset.ttf,nintendo_ext.ttf,OFL.txt} $assets/fonts/
cp -R "$bloodframe"/assets/. $assets/
cp licenses/* $assets/licenses/
date > $out/stamp
if [ -d "$old.$$" ]; then rm -r "$old.$$"; fi
