#!/bin/sh
# Builds SoundProbe, an armv7 iOS 6 app linked against the stub libraries in stubs/, with the
# sound files it plays, packed as an unencrypted IPA. Needs clang with the ARM target, Apple's ld
# and afconvert.
# Usage: build.sh OUTPUT.ipa
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"
OUTPUT="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
APP="$WORK/Payload/SoundProbe.app"
mkdir -p "$APP"
rustc --edition 2021 -O "$HERE/tone.rs" -o "$WORK/tone"
"$WORK/tone" "$APP/tap.wav"
afconvert -f caff -d ima4 "$APP/tap.wav" "$APP/tap.caf"
afconvert -f AIFF -d BEI16 "$APP/tap.wav" "$APP/tap.aif"
# ARM rather than Thumb code, as for BuzzBee: the linker leaves the Thumb bit out of Objective-C
# method addresses for this old target.
clang -target armv7-apple-ios6.0 -marm -O2 -fno-objc-arc -fobjc-runtime=ios-6.0 -Wall -Wno-incompatible-sysroot \
    -Wno-four-char-constants -fno-stack-protector -isysroot /var/empty -c "$HERE/SoundProbe.m" -o "$WORK/SoundProbe.o"
clang -target armv7-apple-ios6.0 -Wno-incompatible-sysroot -isysroot /var/empty -nostdlib -Wl,-dead_strip \
    -o "$APP/SoundProbe" "$WORK/SoundProbe.o" "$HERE"/stubs/*.tbd
cp "$HERE/Info.plist" "$APP/Info.plist"
rm -f "$OUTPUT"
(cd "$WORK" && COPYFILE_DISABLE=1 zip -qrX "$OUTPUT" Payload)
echo "$OUTPUT"
