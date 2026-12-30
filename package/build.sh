#!/bin/sh
# Builds the app into target/Blesk-app. This then copies it to Applications:
#   ditto target/Blesk-app /Applications/Blesk.app
# The folder has no .app extension on purpose, so that macOS does not see two identical apps.
set -e
cd "$(dirname "$0")/.."
# Panic messages would otherwise carry the paths of the computer it was built on.
RUSTFLAGS="--remap-path-prefix=$HOME/.cargo=cargo --remap-path-prefix=$PWD=blesk" cargo build --release
cargo run --quiet --example icon
iconutil -c icns target/Blesk.iconset -o target/Blesk.icns
APP=target/Blesk-app
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
rm -rf "$APP/Contents/Resources/licenses"
cp -R package/licenses "$APP/Contents/Resources/"
cp LICENSE "$APP/Contents/Resources/licenses/Blesk.txt"
cp package/Info.plist "$APP/Contents/Info.plist"
cp -R package/languages/*.lproj "$APP/Contents/Resources/"
cp target/Blesk.icns "$APP/Contents/Resources/Blesk.icns"
cp target/release/blesk "$APP/Contents/MacOS/Blesk"
sh package/helper.sh "$APP/Contents/Helpers/blesk-helper"
[ ! -f "$APP/Contents/Helpers/blesk-helper" ] || codesign --force --sign - "$APP/Contents/Helpers/blesk-helper"
codesign --force --sign - "$APP"
codesign --verify --strict "$APP"
echo "done: $APP"
