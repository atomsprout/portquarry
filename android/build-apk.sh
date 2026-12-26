#!/usr/bin/env bash
set -euo pipefail

output=${1:-}
if [[ -n "$output" && "$output" != /* ]]; then
    output="$PWD/$output"
fi
cd "$(dirname "$0")/.."
version=${2:-0.3.1-dev}
version_code=${3:-20017}
release=false
if [[ -n "$output" ]]; then
    release=true
    : "${ANDROID_RELEASE_KEYSTORE:?Set ANDROID_RELEASE_KEYSTORE to the APK signing keystore}"
    : "${ANDROID_RELEASE_KEY_ALIAS:?Set ANDROID_RELEASE_KEY_ALIAS to the signing key alias}"
    : "${ANDROID_RELEASE_STORE_PASSWORD:?Set ANDROID_RELEASE_STORE_PASSWORD}"
    if [[ ! -r "$ANDROID_RELEASE_KEYSTORE" ]]; then
        printf 'Cannot read Android release keystore: %s\n' "$ANDROID_RELEASE_KEYSTORE" >&2
        exit 1
    fi
else
    output="$PWD/build/dist/verification/PortQuarry-$version-Android-arm64.apk"
fi
sdk=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Library/Android/sdk}}
tools="$sdk/build-tools/${ANDROID_BUILD_TOOLS_VERSION:-36.0.0}"
platform="$sdk/platforms/android-36/android.jar"
ndk=${ANDROID_NDK_HOME:-$sdk/ndk/28.1.13356709}
case "$(uname -s)" in
    Darwin) host=darwin-x86_64 ;;
    Linux) host=linux-x86_64 ;;
    *) printf 'Unsupported Android build host\n' >&2; exit 1 ;;
esac
linker="$ndk/toolchains/llvm/prebuilt/$host/bin/aarch64-linux-android24-clang"
if [[ ! -x "$linker" || ! -x "$tools/aapt2" || ! -f "$platform" ]]; then
    printf 'Install Android SDK Platform 36, Build Tools 36.0.0 and NDK 28.1.13356709, or configure their locations.\n' >&2
    exit 1
fi

work="$PWD/build/android"
mkdir -p "$work" "$(dirname "$output")"
stage=$(mktemp -d "$work/apk.XXXXXXXX")
trap 'rm -r -- "$stage"' EXIT
mkdir -p "$stage/classes" "$stage/package/lib/arm64-v8a" "$stage/package/assets"
mkdir -p "$stage/res/mipmap-nodpi"
cp sites/assets/icon.png "$stage/res/mipmap-nodpi/ic_launcher.png"
cp android/assets/boot_apple_white.png android/assets/boot_apple_black.png "$stage/package/assets/"
"$tools/aapt2" compile --dir "$stage/res" -o "$stage/resources.zip"

set -- --locked --release --lib --target aarch64-linux-android --manifest-path mobile/Cargo.toml
if [[ ${PQ_ANDROID_JIT:-1} == 1 ]]; then
    set -- "$@" --features android-jit
fi
CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$linker" CC_aarch64_linux_android="$linker" \
    AR_aarch64_linux_android="${linker%/*}/llvm-ar" \
    cargo build "$@"
cp mobile/target/aarch64-linux-android/release/libportquarry_mobile.so \
    "$stage/package/lib/arm64-v8a/"
bash android/build-openal.sh "$ndk" "$work" "$stage"
"${linker%/*}/llvm-strip" --strip-unneeded "$stage/package/lib/arm64-v8a/"*.so

if [[ -n ${PQ_BUZZBEE_IPA:-} ]]; then
    cp "$PQ_BUZZBEE_IPA" "$stage/package/assets/BuzzBee.ipa"
elif [[ $(uname -s) == Darwin ]]; then
    games/buzzbee/build.sh "$stage/package/assets/BuzzBee.ipa" >/dev/null
else
    printf 'Set PQ_BUZZBEE_IPA to BuzzBee.ipa built from this checkout on macOS.\n' >&2
    exit 1
fi

javac --release 8 -classpath "$platform" -d "$stage/classes" android/src/dev/portquarry/android/*.java
jar cf "$stage/classes.jar" -C "$stage/classes" .
"$tools/d8" --release --min-api 24 --lib "$platform" --output "$stage/package" "$stage/classes.jar"
set -- -I "$platform" --manifest android/AndroidManifest.xml \
    --version-name "$version" --version-code "$version_code" -o "$stage/base.apk"
if [[ "$release" == false ]]; then
    set -- --debug-mode "$@"
    # A test copy under another package name installs next to the released app.
    if [[ -n ${PQ_ANDROID_PACKAGE:-} ]]; then
        set -- --rename-manifest-package "$PQ_ANDROID_PACKAGE" "$@"
    fi
fi
"$tools/aapt2" link "$@" "$stage/resources.zip"
cp LICENSE THIRD-PARTY-NOTICES.txt "$stage/package/assets/"
(cd "$stage/package" && zip -q -0 "$stage/base.apk" classes.dex lib/arm64-v8a/*.so assets/boot_apple_*.png \
    assets/*.ipa assets/*.tar.bz2 \
    && zip -q "$stage/base.apk" assets/LICENSE assets/*NOTICES.txt)
"$tools/zipalign" -f -P 16 4 "$stage/base.apk" "$stage/aligned.apk"

if [[ "$release" == true ]]; then
    sign_options=(--ks "$ANDROID_RELEASE_KEYSTORE" --ks-key-alias "$ANDROID_RELEASE_KEY_ALIAS"
        --ks-pass env:ANDROID_RELEASE_STORE_PASSWORD)
    if [[ -n "${ANDROID_RELEASE_KEY_PASSWORD:-}" ]]; then
        sign_options+=(--key-pass env:ANDROID_RELEASE_KEY_PASSWORD)
    fi
else
    key="$work/test.jks"
    if [[ ! -e "$key" ]]; then
        keytool -genkeypair -keystore "$key" -alias portquarry-local -keyalg RSA -keysize 2048 \
            -validity 3650 -dname 'CN=PortQuarry local testing' -storepass android -keypass android
    fi
    sign_options=(--ks "$key" --ks-key-alias portquarry-local --ks-pass pass:android --key-pass pass:android)
fi
"$tools/apksigner" sign "${sign_options[@]}" --out "$stage/signed.apk" "$stage/aligned.apk"
"$tools/apksigner" verify "$stage/signed.apk"
"$tools/zipalign" -c -P 16 4 "$stage/signed.apk"
mv "$stage/signed.apk" "$output"
printf '%s\n' "$output"
