#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=13.0
cargo build --locked --release --lib
rust_lib="${CARGO_TARGET_DIR:-target}/release/libjiralight.a"
app_dir=build/JiraLight.app
mkdir -p "$app_dir/Contents/MacOS" build/swift-cache
cp macos/Info.plist "$app_dir/Contents/Info.plist"
arch="$(uname -m)"
swiftc -swift-version 5 -O -target "$arch-apple-macosx13.0" \
    -module-cache-path build/swift-cache -import-objc-header macos/JiraCore.h \
    macos/main.swift macos/Connection.swift macos/JiraWindow.swift \
    "$rust_lib" -framework AppKit -framework Security \
    -framework SystemConfiguration -framework ImageIO \
    -o "$app_dir/Contents/MacOS/JiraLight"
codesign --force --sign - --identifier com.jiralight.desktop "$app_dir"
printf 'Built %s\n' "$app_dir"
