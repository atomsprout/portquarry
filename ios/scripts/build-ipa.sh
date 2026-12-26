#!/bin/sh
# Build an unsigned PortQuarry.ipa for physical devices.
# Sign it with your own identity (Xcode, AltStore, SideStore, ...) before installing.
# Usage: build-ipa.sh [output.ipa] [firmware archive to bundle]
set -e
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
OUTPUT="${1:-$REPO/build/dist/PortQuarry-iOS-arm64-unsigned.ipa}"
case "$OUTPUT" in
    /*) ;;
    *) OUTPUT="$PWD/$OUTPUT" ;;
esac
FIRMWARE="$2"
case "$FIRMWARE" in
    ""|/*) ;;
    *) FIRMWARE="$PWD/$FIRMWARE" ;;
esac
cd "$REPO/ios"
DERIVED=../build/ios-derived-device-native
mkdir -p ../build
xcodegen generate >/dev/null
if [ -n "$IOS_MARKETING_VERSION" ]; then
    set -- "MARKETING_VERSION=$IOS_MARKETING_VERSION"
else
    set --
fi
xcodebuild -project PortQuarry.xcodeproj -scheme PortQuarry -sdk iphoneos -configuration Release \
    -destination 'generic/platform=iOS' -derivedDataPath "$DERIVED" \
    CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO CODE_SIGN_IDENTITY="" PQ_BUNDLED_FIRMWARE="$FIRMWARE" "$@" build > ../build/ios-device-build.log 2>&1 \
    || { grep -E 'error' ../build/ios-device-build.log | head -20; exit 1; }
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir "$STAGE/Payload"
cp -R "$DERIVED/Build/Products/Release-iphoneos/PortQuarry.app" "$STAGE/Payload/"
mkdir -p "$(dirname "$OUTPUT")"
rm -f "$OUTPUT"
# A bundled firmware is already compressed; storing it keeps packaging fast.
(cd "$STAGE" && zip -qry -n .zst:.xz:.gz "$OUTPUT" Payload)
(cd "$(dirname "$OUTPUT")" && shasum -a 256 "$(basename "$OUTPUT")" > "$(basename "$OUTPUT").sha256")
echo "$OUTPUT"
