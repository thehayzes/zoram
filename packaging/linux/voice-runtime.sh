#!/usr/bin/env bash
set -euo pipefail

archive="$(mktemp)"
trap 'rm -f -- "$archive"' EXIT
curl --fail --location --retry 3 \
    https://github.com/microsoft/onnxruntime/releases/download/v1.24.2/onnxruntime-linux-x64-1.24.2.tgz \
    --output "$archive"
echo "43725474ba5663642e17684717946693850e2005efbd724ac72da278fead25e6  $archive" | sha256sum --check
mkdir -p target/release/voice-runtime
tar -xOzf "$archive" onnxruntime-linux-x64-1.24.2/lib/libonnxruntime.so.1.24.2 \
    > target/release/voice-runtime/libonnxruntime.so
tar -xOzf "$archive" onnxruntime-linux-x64-1.24.2/lib/libonnxruntime_providers_shared.so \
    > target/release/voice-runtime/libonnxruntime_providers_shared.so
tar -xOzf "$archive" onnxruntime-linux-x64-1.24.2/LICENSE \
    > target/release/voice-runtime/LICENSE
tar -xOzf "$archive" onnxruntime-linux-x64-1.24.2/ThirdPartyNotices.txt \
    > target/release/voice-runtime/ThirdPartyNotices.txt
