#!/bin/bash
set -euo pipefail

source_dir="${1:?Pass the ONNX Runtime v1.24.2 source checkout with submodules initialized}"
source_dir="$(cd "$source_dir" && pwd)"
root="$(pwd)"
expected_commit="058787ceead760166e3c50a0a4cba8a833a6f53f"
test "$(git -C "$source_dir" rev-parse HEAD)" = "$expected_commit"
test -z "$(git -C "$source_dir" status --porcelain --untracked-files=no)"
submodules="$(git -C "$source_dir" submodule status --recursive)"
if printf '%s\n' "$submodules" | grep -Eq '^[-+U]'; then
    echo "ONNX Runtime submodules are missing or do not match the pinned commit." >&2
    exit 1
fi

mkdir -p "$root/target/voice-runtime-macos"
build_dir="$root/target/voice-runtime-macos/intel-build"
(
    cd "$source_dir"
    ./build.sh --config Release --build_shared_lib --build_dir "$build_dir" \
        --parallel 2 --skip_tests --skip_submodule_sync --compile_no_warning_as_error \
        --cmake_extra_defines CMAKE_OSX_ARCHITECTURES=x86_64 onnxruntime_BUILD_UNIT_TESTS=OFF
)

archive="$(mktemp)"
trap 'rm -f -- "$archive"' EXIT
curl --fail --location --retry 3 \
    https://github.com/microsoft/onnxruntime/releases/download/v1.24.2/onnxruntime-osx-arm64-1.24.2.tgz \
    --output "$archive"
echo "0af4fa503e8ea285245b47ee42d0a7461b8156a81270857da0c1d4ecf858abde  $archive" | shasum -a 256 --check
tar -xOzf "$archive" onnxruntime-osx-arm64-1.24.2/lib/libonnxruntime.1.24.2.dylib \
    > "$root/target/voice-runtime-macos/arm64.dylib"
tar -xOzf "$archive" onnxruntime-osx-arm64-1.24.2/LICENSE \
    > "$root/target/voice-runtime-macos/LICENSE"
tar -xOzf "$archive" onnxruntime-osx-arm64-1.24.2/ThirdPartyNotices.txt \
    > "$root/target/voice-runtime-macos/ThirdPartyNotices.txt"
lipo -create "$root/target/voice-runtime-macos/arm64.dylib" \
    "$build_dir/Release/libonnxruntime.1.24.2.dylib" \
    -output "$root/target/voice-runtime-macos/libonnxruntime.dylib"
lipo "$root/target/voice-runtime-macos/libonnxruntime.dylib" -verify_arch arm64 x86_64
install_name_tool -id @rpath/libonnxruntime.dylib "$root/target/voice-runtime-macos/libonnxruntime.dylib"
codesign --force --sign - "$root/target/voice-runtime-macos/libonnxruntime.dylib"
