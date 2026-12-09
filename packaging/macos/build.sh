#!/bin/bash
set -euo pipefail

version="${1:?Usage: bash packaging/macos/build.sh VERSION}"
case "$version" in
    *[!0-9.]*|'') echo "Invalid version: $version" >&2; exit 1 ;;
esac

cargo build --release -p atom-app --target aarch64-apple-darwin
cargo build --release -p atom-app --target x86_64-apple-darwin

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
app="$work/image/ATom.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$work/icon.iconset" dist
cp packaging/macos/Info.plist "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $version" "$app/Contents/Info.plist"
lipo -create target/aarch64-apple-darwin/release/atom target/x86_64-apple-darwin/release/atom \
    -output "$app/Contents/MacOS/atom"
lipo "$app/Contents/MacOS/atom" -verify_arch arm64 x86_64
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" crates/atom-app/assets/icon.png --out "$work/icon.iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z "$double" "$double" crates/atom-app/assets/icon.png --out "$work/icon.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$work/icon.iconset" -o "$app/Contents/Resources/atom.icns"
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"
ln -s /Applications "$work/image/Applications"
hdiutil create -volname Zoram -srcfolder "$work/image" -format UDZO "dist/ATom-$version-macos-universal.dmg"
