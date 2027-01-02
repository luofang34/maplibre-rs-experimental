#!/usr/bin/env bash
# Builds `maplibre-mobile` for Android (`arm64-v8a`) and regenerates UniFFI Kotlin bindings.
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
kotlin_out="$repo_root/android/maplibre-kit/src/main/kotlin"
jni_out="$repo_root/android/maplibre-kit/src/main/jniLibs"

echo "==> Building host maplibre-mobile for uniffi-bindgen"
cargo build --manifest-path "$repo_root/Cargo.toml" -p maplibre-mobile --release

mkdir -p "$kotlin_out" "$jni_out"
echo "==> Generating Kotlin UniFFI bindings"
cargo run --manifest-path "$repo_root/Cargo.toml" -p maplibre-mobile --features bindgen-cli --bin uniffi-bindgen -- \
  generate --library "$repo_root/target/release/libmaplibre_mobile.dylib" \
  --language kotlin --out-dir "$kotlin_out"

if command -v cargo-ndk >/dev/null 2>&1; then
  echo "==> Building Android .so libraries with cargo-ndk"
  cargo ndk -t arm64-v8a -o "$jni_out" build --manifest-path "$repo_root/Cargo.toml" -p maplibre-mobile --release
else
  echo "cargo-ndk not installed; skipping Android .so compilation." >&2
fi
