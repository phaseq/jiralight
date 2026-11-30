#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
MACOSX_DEPLOYMENT_TARGET="$(plutil -extract LSMinimumSystemVersion raw -o - macos/Info.plist)"
export MACOSX_DEPLOYMENT_TARGET
rust_target=aarch64-apple-darwin
cargo build --locked --release --lib --target "$rust_target"
rust_lib="${CARGO_TARGET_DIR:-target}/$rust_target/release/libjiralight.a"
app_dir=build/JiraLight.app
mkdir -p "$app_dir/Contents/MacOS" build/swift-cache
cp macos/Info.plist "$app_dir/Contents/Info.plist"
swiftc -swift-version 5 -O -target "arm64-apple-macosx$MACOSX_DEPLOYMENT_TARGET" \
    -module-cache-path build/swift-cache -import-objc-header macos/JiraCore.h \
    macos/main.swift macos/Connection.swift macos/JiraWindow.swift \
    "$rust_lib" -framework AppKit -framework Security \
    -framework SystemConfiguration -framework ImageIO \
    -o "$app_dir/Contents/MacOS/JiraLight"
codesign --force --sign - --identifier com.jiralight.desktop "$app_dir"
printf 'Built %s\n' "$app_dir"
