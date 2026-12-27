#!/bin/sh
# Build a portable Apple silicon package on macOS. No hosted runner or signing account.
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n '/^\[workspace.package\]/,/^\[workspace.dependencies\]/ s/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
test -n "$version"
cargo build --locked --release --target aarch64-apple-darwin -p opendive-native
out="$PWD/target/release/installer"
mkdir -p "$out"
stage=$(mktemp -d "$out/stage.XXXXXX")
app="$stage/OpenDive.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/aarch64-apple-darwin/release/opendive "$app/Contents/MacOS/opendive"
cp native/icons/opendive.icns "$app/Contents/Resources/opendive.icns"
sed "s/VERSION/$version/g" native/installer/Info.plist > "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
cp -R chrome-extension LICENSE README.md "$stage/"
archive="$out/OpenDive-$version-macos-arm64.zip"
ditto -c -k --norsrc "$stage" "$archive"
shasum -a 256 "$archive"
