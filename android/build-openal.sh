#!/usr/bin/env bash
set -euo pipefail

ndk=$1
cache=$2
output=$3
source_name=openal-soft-1.24.3
archive_name=$source_name.tar.bz2
archive="$cache/$archive_name"
checksum=cb5e6197a1c0da0edcf2a81024953cc8fa8545c3b9474e48c852af709d587892

verify() {
    printf '%s  %s\n' "$checksum" "$1" | shasum -a 256 -c - >/dev/null
}

stage=$(mktemp -d "$output/openal.XXXXXXXX")
if [[ ! -f "$archive" ]] || ! verify "$archive" 2>/dev/null; then
    curl --fail --silent --show-error --location --retry 2 \
        "https://openal-soft.org/openal-releases/$archive_name" -o "$stage/$archive_name"
    verify "$stage/$archive_name"
    mv "$stage/$archive_name" "$archive"
fi
tar -xf "$archive" -C "$stage"
source="$stage/$source_name"
cmake -S "$source" -B "$stage/build" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_TOOLCHAIN_FILE="$ndk/build/cmake/android.toolchain.cmake" \
    -DANDROID_ABI=arm64-v8a -DANDROID_PLATFORM=android-24 -DANDROID_STL=c++_static \
    -DALSOFT_BACKEND_OBOE=OFF -DALSOFT_REQUIRE_OPENSL=ON -DALSOFT_BACKEND_WAVE=OFF \
    -DALSOFT_UTILS=OFF -DALSOFT_EXAMPLES=OFF -DALSOFT_EMBED_HRTF_DATA=OFF
cmake --build "$stage/build" --parallel "${CMAKE_BUILD_PARALLEL_LEVEL:-4}"
cp "$stage/build/libopenal.so" "$output/package/lib/arm64-v8a/"
cp "$archive" "$output/package/assets/"
cat "$source/COPYING" "$source/BSD-3Clause" "$source/LICENSE-pffft" \
    "$source/fmt-11.1.1/LICENSE" > "$output/package/assets/OPENAL-SOFT-NOTICES.txt"
