#!/bin/sh
# Builds a signed and notarized disk image: target/Blesk-<version>.dmg
# Needs a "Developer ID Application" certificate in the keychain and a saved sign-in:
#   xcrun notarytool store-credentials blesk --team-id <team>
# `package/release.sh --local` signs only, without sending anything to Apple.
set -e
cd "$(dirname "$0")/.."
ID="${SIGN_ID:-Developer ID Application}"
PROFILE="${NOTARY_PROFILE:-blesk}"
VERSION=$(/usr/libexec/PlistBuddy -c "Print CFBundleShortVersionString" package/Info.plist)
sh package/build.sh
DMG="target/Blesk-$VERSION.dmg"
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
APP="$STAGE/dmg/Blesk.app"
mkdir "$STAGE/dmg"
ditto target/Blesk-app "$APP"
# The published app must have the helper, only a build on an older Mac may be without it.
codesign --force --options runtime --timestamp --identifier app.blesk.fotky.helper --sign "$ID" "$APP/Contents/Helpers/blesk-helper"
codesign --force --options runtime --timestamp --sign "$ID" "$APP"
codesign --verify --strict "$APP"

notarize() {
    xcrun notarytool submit "$1" --keychain-profile "$PROFILE" --wait | tee "$STAGE/log"
    grep -q "status: Accepted" "$STAGE/log"
}

if [ "$1" != "--local" ]; then
    ditto -c -k --keepParent "$APP" "$STAGE/Blesk.zip"
    notarize "$STAGE/Blesk.zip"
    xcrun stapler staple "$APP"
fi
ln -s /Applications "$STAGE/dmg/Applications"
hdiutil create -quiet -ov -volname Blesk -srcfolder "$STAGE/dmg" -format UDZO "$DMG"
codesign --force --timestamp --sign "$ID" "$DMG"
if [ "$1" != "--local" ]; then
    notarize "$DMG"
    xcrun stapler staple "$DMG"
    spctl --assess --type open --context context:primary-signature --verbose "$DMG"
fi
echo "done: $DMG"
