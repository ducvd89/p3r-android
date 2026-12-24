#!/usr/bin/env bash
# cargo's runner for Android test binaries: runs one in a folder of its own under /data/local/tmp and removes it.
# It installs nothing and starts no app.
set -euo pipefail
adb="${ANDROID_HOME:-$HOME/Library/Android/sdk}/platform-tools/adb"
dir="/data/local/tmp/p3r-test-$$"; exe="$1"; shift
trap '"$adb" shell rm -rf "$dir"' EXIT
"$adb" shell mkdir -p "$dir"; "$adb" push "$exe" "$dir/t" >/dev/null
"$adb" shell "cd $dir && chmod 755 t && TMPDIR=$dir ./t $*"
