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

if [[ "${ZORAM_VOICE_ONNX:-0}" == "1" ]]; then
    archive="$(mktemp)"
    trap 'rm -f -- "$archive" "$archive.arm64" "$archive.x86_64"' EXIT
    curl --fail --location --retry 3 \
        https://repo.maven.apache.org/maven2/com/microsoft/onnxruntime/onnxruntime-android/1.24.2/onnxruntime-android-1.24.2.aar \
        --output "$archive"
    echo "bc461499a735653dff285a6a3477d28b9cfd119a09c7753eaf003426b577f223  $archive" | sha256sum --check
    unzip -p "$archive" jni/arm64-v8a/libonnxruntime.so > "$archive.arm64"
    unzip -p "$archive" jni/x86_64/libonnxruntime.so > "$archive.x86_64"
    test -s "$archive.arm64"
    test -s "$archive.x86_64"
    cp "$archive.arm64" android/app/src/main/jniLibs/arm64-v8a/libonnxruntime.so
    cp "$archive.x86_64" android/app/src/main/jniLibs/x86_64/libonnxruntime.so
else
    rm -f android/app/src/main/jniLibs/arm64-v8a/libonnxruntime.so \
        android/app/src/main/jniLibs/x86_64/libonnxruntime.so
fi
