#!/bin/sh
# Builds the helper for people, descriptions and selecting by clicks: package/helper.sh <where to>
# It needs Xcode 27 or newer; without it Blesk works too, only these things are missing.
set -e
cd "$(dirname "$0")/.."
SDK=$(xcrun --sdk macosx --show-sdk-version 2>/dev/null | cut -d. -f1)
if [ "${SDK:-0}" -lt 27 ]; then
    echo "helper skipped: it needs Xcode 27"
    rm -f "$1"
    exit 0
fi
mkdir -p "$(dirname "$1")"
xcrun --sdk macosx swiftc -O -parse-as-library -file-prefix-map "$PWD=blesk" -target arm64-apple-macos27.0 helper/main.swift -o "$1"
