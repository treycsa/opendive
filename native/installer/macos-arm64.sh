#!/bin/sh
# Build a portable Apple silicon package on macOS. No hosted runner or signing account.
set -eu
cd "$(dirname "$0")/../.."
version=$(grep -A 1 '^\[workspace.package\]' Cargo.toml | tail -n 1 | cut -d '"' -f 2)
test -n "$version"
cargo build --locked --release --target aarch64-apple-darwin -p opendive-native
cargo build --locked --release --target aarch64-apple-darwin -p opendive-mcp
out="$PWD/target/release/installer"
mkdir -p "$out"
stage=$(mktemp -d "$out/stage.XXXXXX")
app="$stage/OpenDive.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/aarch64-apple-darwin/release/opendive "$app/Contents/MacOS/opendive"
cp target/aarch64-apple-darwin/release/opendive-mcp "$app/Contents/MacOS/opendive-mcp"
cp native/icons/opendive.icns "$app/Contents/Resources/opendive.icns"
sed "s/VERSION/$version/g" native/installer/Info.plist > "$app/Contents/Info.plist"
codesign --force --sign - "$app/Contents/MacOS/opendive-mcp"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
cp -R chrome-extension LICENSE README.md "$stage/"
archive="$out/OpenDive-$version-macos-arm64.zip"
ditto -c -k --norsrc "$stage" "$archive"
shasum -a 256 "$archive"
