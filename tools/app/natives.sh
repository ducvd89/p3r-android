#!/bin/bash
# Exactly one Java_ export for each native of dev.p3r, and no other: Host's in libnxhost.so, the rest in libp3rapp.so.
# Usage: ./natives.sh [libnxhost.so]  (after ../../build.sh)
set -euo pipefail
. "$(dirname "$0")/../../env.sh"
cd "$(dirname "$0")/../.."
lib="${1:-build/$(basename "$PWD")/libnxhost.so}"
java=legacy/android/app/src/main/java/dev
declared() {   # <file> <JNI class prefix>
  grep -ohE '\bnative [A-Za-z0-9_.]+(\[\])* [A-Za-z0-9_]+ *\(' "$1" | sed -E "s/.* ([A-Za-z0-9_]+) *\(/Java_$2_\1/"  || true
}
want=$(declared $java/p3r/Host.java dev_p3r_Host | sort)
have=$("$LLVM_BIN/llvm-nm" -D --defined-only "$lib" | awk '$3 ~ /^Java_/ {print $3}' | sort)
compare() {   # <library name>
  if diff <(echo "$want") <(echo "$have"); then echo "$1: natives OK ($(echo "$want" | wc -l | tr -d ' '))"; else echo "$1: natives FAILED (< declared without export, > exported without native)"; exit 1; fi
}
compare libnxhost.so

# libp3rapp.so, when built (cargo build -p p3r-app --profile pack): every class of dev.p3r that has natives
app=target/aarch64-linux-android/pack/libp3rapp.so
[ -f "$app" ] || { echo "libp3rapp.so: not built, not checked"; exit 0; }
want=$(for f in $(grep -rlw native $java/p3r --include='*.java' | grep -vx "$java/p3r/Host.java"); do
  c=${f#$java/}; declared "$f" "dev_$(echo "${c%.java}" | tr / _)"; done| sort)
have=$("$LLVM_BIN/llvm-nm" -D --defined-only "$app" | awk '$3 ~ /^Java_/ {print $3}' | sort)
compare libp3rapp.so
