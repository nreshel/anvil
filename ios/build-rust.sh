#!/usr/bin/env bash
# Builds anvil-mobile (the tuner and llama.cpp) for iPhone and iPad, and for the
# simulator on an Apple silicon Mac, then writes its Swift side. Xcode finds
# both in ios/Generated: AnvilMobile.xcframework and swift/anvil_mobile.swift.
#
#   ios/build-rust.sh            # release, as the app ships
#   PROFILE=dev ios/build-rust.sh  # faster to build, slower to run
set -euo pipefail

cd "$(dirname "$0")/.."
profile=${PROFILE:-release}
folder=$([ "$profile" = dev ] && echo debug || echo "$profile")
out=ios/Generated
# .cargo/config.toml names a folder on Windows.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target/ios}
# The oldest iOS the app runs on (project.yml), for llama.cpp's C++ too.
export IPHONEOS_DEPLOYMENT_TARGET=17.0
# IOS_TARGETS=aarch64-apple-ios builds only for a real iPhone: half the time.
read -r -a targets <<< "${IOS_TARGETS:-aarch64-apple-ios aarch64-apple-ios-sim}"

rustup target add "${targets[@]}"
for target in "${targets[@]}"; do
    # Only the static library: an iOS app can't load a library of its own.
    cargo rustc -p anvil-mobile --lib --crate-type staticlib --locked \
        --profile "$profile" --target "$target"
done

rm -rf "$out"
mkdir -p "$out/headers"
# The interface is in the library: any of them will do.
cargo run -p uniffi-bindgen --locked -- generate \
    --library "$CARGO_TARGET_DIR/${targets[0]}/$folder/libanvil_mobile.a" \
    --language swift --out-dir "$out/swift"
mv "$out/swift/anvil_mobileFFI.h" "$out/headers/"
# Xcode looks for this name.
mv "$out/swift/anvil_mobileFFI.modulemap" "$out/headers/module.modulemap"

args=()
for target in "${targets[@]}"; do
    args+=(-library "$CARGO_TARGET_DIR/$target/$folder/libanvil_mobile.a" -headers "$out/headers")
done
xcodebuild -create-xcframework "${args[@]}" -output "$out/AnvilMobile.xcframework"
echo "Built $out/AnvilMobile.xcframework"
