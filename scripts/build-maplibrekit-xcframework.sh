#!/usr/bin/env bash
# Builds `maplibre-mobile` staticlibs for Apple platforms, generates Swift UniFFI bindings,
# and packages `apple/build/MapLibreMobileFFI.xcframework`.
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
out_dir="$repo_root/apple/build"
xcf_path="$out_dir/MapLibreMobileFFI.xcframework"
swift_out="$repo_root/apple/MapLibreKit/Sources/MapLibreKit/Generated"
headers_out="$repo_root/apple/MapLibreKit/Sources/maplibre_mobileFFI/include"

targets=(
  aarch64-apple-darwin
  aarch64-apple-ios
  aarch64-apple-ios-sim
)

rustup target add "${targets[@]}"

export IPHONEOS_DEPLOYMENT_TARGET=17.0
export MACOSX_DEPLOYMENT_TARGET=14.0

for triple in "${targets[@]}"; do
  echo "==> Building maplibre-mobile for $triple"
  cargo build --manifest-path "$repo_root/Cargo.toml" -p maplibre-mobile --target "$triple" --release
done

mkdir -p "$swift_out" "$headers_out" "$out_dir"
echo "==> Generating Swift UniFFI bindings"
cargo run --manifest-path "$repo_root/Cargo.toml" -p maplibre-mobile --features bindgen-cli --bin uniffi-bindgen -- \
  generate \
  --library "$repo_root/target/aarch64-apple-darwin/release/libmaplibre_mobile.dylib" \
  --language swift \
  --out-dir "$swift_out"

mv -f "$swift_out"/*.h "$headers_out/"
mv -f "$swift_out"/*.modulemap "$headers_out/module.modulemap"

rm -rf "$xcf_path"
echo "==> Creating $xcf_path"
xcodebuild -create-xcframework \
  -library "$repo_root/target/aarch64-apple-darwin/release/libmaplibre_mobile.a" -headers "$headers_out" \
  -library "$repo_root/target/aarch64-apple-ios/release/libmaplibre_mobile.a" -headers "$headers_out" \
  -library "$repo_root/target/aarch64-apple-ios-sim/release/libmaplibre_mobile.a" -headers "$headers_out" \
  -output "$xcf_path"

echo "==> Ready: $xcf_path"
