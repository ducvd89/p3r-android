#!/usr/bin/env bash
# Builds the Rust host, then libnxhost.so with what is left of the C. Usage: ./build.sh [ninja target...]
set -euo pipefail
cd "$(dirname "$0")"; . ./env.sh
lib=; out="build/$(basename "$PWD")"   # a copy of this folder has a build folder of its own
if [ -f Cargo.toml ]; then
  "$CARGO" build --release --target aarch64-linux-android -p p3r-host
  lib="$PWD/target/aarch64-linux-android/release/libp3r_host.a"
fi
"$CMAKE_BIN/cmake" -S native -B "$out" -G Ninja -DPython3_EXECUTABLE="$PY" -DP3R_RUST_LIB="$lib" \
  -DCMAKE_MAKE_PROGRAM="$CMAKE_BIN/ninja" -DCMAKE_TOOLCHAIN_FILE="$NDK/build/cmake/android.toolchain.cmake" \
  -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=33 -DCMAKE_BUILD_TYPE=RelWithDebInfo >/dev/null
"$CMAKE_BIN/ninja" -k 0 -C "$out" "${@:-nxhost}"
