#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
ndk="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to an installed Android NDK}"
toolchain="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
test -x "$toolchain/aarch64-linux-android26-clang"
test -x "$toolchain/x86_64-linux-android26-clang"

export CC_aarch64_linux_android="$toolchain/aarch64-linux-android26-clang"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
export CXX_aarch64_linux_android="$toolchain/aarch64-linux-android26-clang++"
export AR_aarch64_linux_android="$toolchain/llvm-ar"
export CC_x86_64_linux_android="$toolchain/x86_64-linux-android26-clang"
export CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER="$CC_x86_64_linux_android"
export CXX_x86_64_linux_android="$toolchain/x86_64-linux-android26-clang++"
export AR_x86_64_linux_android="$toolchain/llvm-ar"

features=()
if [[ "${ZORAM_VOICE_ONNX:-0}" == "1" ]]; then
    features+=(--features atom-core/voice-onnx)
fi
cargo build --locked --release -p zoram-android "${features[@]}" --target aarch64-linux-android
cargo build --locked --release -p zoram-android "${features[@]}" --target x86_64-linux-android
mkdir -p android/app/src/main/jniLibs/{arm64-v8a,x86_64}
cp target/aarch64-linux-android/release/libzoram_android.so android/app/src/main/jniLibs/arm64-v8a/
cp target/x86_64-linux-android/release/libzoram_android.so android/app/src/main/jniLibs/x86_64/
