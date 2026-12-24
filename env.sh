# Tool paths for this machine come from ANDROID_HOME; nothing private is written here.
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
export NDK="$ANDROID_HOME/ndk/28.2.13676358"
export CMAKE_BIN="$(ls -d "$ANDROID_HOME"/cmake/*/bin | head -1)"
export LLVM_BIN="$(ls -d "$NDK"/toolchains/llvm/prebuilt/*/bin)"
export CARGO="$(rustup which cargo)"
export PATH="$(dirname "$CARGO"):$PATH"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$LLVM_BIN/aarch64-linux-android33-clang"
# no folder of this machine in the libraries (the sources of crates name theirs in panics)
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="--remap-path-prefix=$HOME=/build"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUNNER="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)/device-test.sh"
_here="$(cd "$(dirname "${BASH_SOURCE[0]:-$0}")" && pwd)"
for _d in "$_here/.." "$_here/../.." "$_here/../../.."; do [ -x "$_d/bananative/bin/python3.14" ] && _py="$(cd "$_d" && pwd)/bananative/bin/python3.14" && break; done
export PY="${P3R_PYTHON:-${_py:-python3}}"
# apksigner needs a Java; Homebrew's is not on the system path
for _d in /opt/homebrew/opt/openjdk@21 /usr/local/opt/openjdk@21; do
  if [ -z "${JAVA_HOME:-}" ] && [ -x "$_d/bin/java" ]; then export JAVA_HOME="$_d/libexec/openjdk.jdk/Contents/Home"; fi
done
