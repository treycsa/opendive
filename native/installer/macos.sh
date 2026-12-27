#!/bin/sh
# Builds the macOS disk image: one app that runs on both Apple and Intel chips.
#
#   native/installer/macos.sh
#
# It needs both Rust targets (rustup target add aarch64-apple-darwin x86_64-apple-darwin). The image
# is written to target/release/installer, named as the website expects: its newest file is the one
# handed out. The app is signed with no identity, as the ones before it were, so macOS asks the
# person to allow it the first time.
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
# The version is the workspace's, the one line that starts so in Cargo.toml.
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
out=target/release/installer
app=$out/image/opendive.app

for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --locked --release -p opendive-native --target "$target"
    cargo build --locked --release -p opendive-mcp --target "$target"
done

rm -rf "$out"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/opendive" \
    target/aarch64-apple-darwin/release/opendive target/x86_64-apple-darwin/release/opendive
lipo -create -output "$app/Contents/MacOS/opendive-mcp" \
    target/aarch64-apple-darwin/release/opendive-mcp target/x86_64-apple-darwin/release/opendive-mcp
cp native/icons/opendive.icns "$app/Contents/Resources/opendive.icns"
sed "s/VERSION/$version/g" native/installer/Info.plist > "$app/Contents/Info.plist"
codesign --force --sign - "$app/Contents/MacOS/opendive-mcp"
codesign --force --sign - "$app"

# Beside the app, the folder to drag it into.
ln -s /Applications "$out/image/Applications"
image=$out/opendive_${version}_universal.dmg
hdiutil create -volname opendive -srcfolder "$out/image" -ov -format UDZO "$image"
echo "$image"
