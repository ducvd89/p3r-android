#!/usr/bin/env bash
# build.sh <version> <out.apk>: stages the libraries and files, then packs the app with Gradle and signs it.
# P3R_KEY: the folder with the release key, its password and the lineage from the key that versions up to 1.1.5 had (its README.txt). Phones
# with those versions take the update only with the lineage. Without the folder the APK keeps Gradle's debug signature: for tests only.
# P3R_DEBUG=1: a test build whose private files adb can read (run-as). Never publish one.
set -euo pipefail
[ $# = 2 ] || { echo "usage: build.sh <version> <out.apk>" >&2; exit 1; }
here="$(cd "$(dirname "$0")" && pwd)"; out="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
"$here/stage.sh"
cd "$here/../.."; . ./env.sh; cd legacy/android/app
# Gradle updates an APK in place and leaves holes in it: always write a new one
for d in build/outputs/apk build/intermediates/apk build/intermediates/incremental/packageRelease; do if [ -d "$d" ]; then rm -r "$d"; fi; done
./gradlew assembleRelease -PappVersion="$1" -PupdateRepo=ducvd89/p3r-android -Pdebug="${P3R_DEBUG:-0}"
apk=$(ls "$PWD"/build/outputs/apk/release/*.apk); cd "$here/../.."
key=${P3R_KEY:-../work/signing/release}
if [ ! -f "$key/p3r-android-release.p12" ]; then cp "$apk" "$out"; echo "signed with the debug key: no release key in $key"; exit; fi
tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
# Android 12 is the oldest this app runs on: scheme 3 alone is enough, and only that one knows the lineage
"$tools/apksigner" sign --ks "$key/p3r-android-release.p12" --ks-key-alias p3r-android --ks-pass "file:$key/password.txt" --lineage "$key/p3r-android.lineage" \
  --rotation-min-sdk-version 28 --v1-signing-enabled false --v2-signing-enabled false --v4-signing-enabled false --out "$out" "$apk"
"$tools/zipalign" -c -P 16 4 "$out"
"$tools/apksigner" verify --print-certs "$out" | grep 'certificate SHA-256'
