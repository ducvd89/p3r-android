#!/usr/bin/env bash
# Lists what nothing reaches: C statics clang calls unused, and the functions the linker drops (C and Rust). Usage: tools/dead.sh   (after ./build.sh)
set -euo pipefail
cd "$(dirname "$0")/.."; . ./env.sh; out=build/dead
"$CMAKE_BIN/cmake" -S native -B "$out" -G Ninja -DPython3_EXECUTABLE="$PY" -DP3R_RUST_LIB="$PWD/target/aarch64-linux-android/release/libp3r_host.a" \
  -DCMAKE_MAKE_PROGRAM="$CMAKE_BIN/ninja" -DCMAKE_TOOLCHAIN_FILE="$NDK/build/cmake/android.toolchain.cmake" -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=33 \
  -DCMAKE_BUILD_TYPE=RelWithDebInfo -DP3R_DEAD=ON >/dev/null
"$CMAKE_BIN/ninja" -C "$out" -t clean >/dev/null; "$CMAKE_BIN/ninja" -C "$out" nxhost > "$out/log.txt" 2>&1 || { grep -E 'error' "$out/log.txt" | head; exit 1; }
"$PY" -I - "$out/log.txt" <<'P'
import re, sys, collections
g = collections.defaultdict(set)
for l in open(sys.argv[1], errors='replace'):
    m = re.search(r'([a-z_A-Z0-9]+\.(?:c|inc|h)):(\d+):\d+: warning: (unused [a-z ]+) \'(\w+)\'', l)
    if m: g[m[1]].add(f'{m[4]}(line {m[2]})')
    m = re.search(r'([a-z_A-Z0-9]+\.c)\.o:\(\.(?:text|bss|data|rodata)(?:\.rel\.ro)?\.(\w+)\)', l)
    if m and not re.match(r'^(str|cst)', m[2]): g[m[1]].add(m[2])
for f in sorted(g): print(f, len(g[f]), ' '.join(sorted(g[f])))
P
