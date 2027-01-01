#!/usr/bin/env just --justfile
# ^ A shebang isn't required, but allows a justfile to be executed
#   like a script, with `./justfile test`, for example.

set shell := ["bash", "--noprofile", "--norc", "-c"]
set windows-shell := ["cmd.exe", "/c"]

export NIGHTLY_TOOLCHAIN := "nightly"
export STABLE_TOOLCHAIN := "stable"
export CARGO_TERM_COLOR := "always"
export RUST_BACKTRACE := "1"

stable-toolchain:
    rustup toolchain install {{ STABLE_TOOLCHAIN }}

stable-override-toolchain: stable-toolchain
    rustup override set {{ STABLE_TOOLCHAIN }}

stable-targets *FLAGS: stable-toolchain
    rustup target add --toolchain {{ STABLE_TOOLCHAIN }} {{ FLAGS }}

stable-install-clippy: stable-toolchain
    rustup component add clippy --toolchain {{ STABLE_TOOLCHAIN }}

nightly-toolchain:
    rustup toolchain install {{ NIGHTLY_TOOLCHAIN }}

nightly-override-toolchain: nightly-toolchain
    rustup override set {{ NIGHTLY_TOOLCHAIN }}

nightly-targets *FLAGS: nightly-toolchain
    rustup target add --toolchain {{ NIGHTLY_TOOLCHAIN }} {{ FLAGS }}
    # We sometimes build the stdlib with nightly
    rustup component add rust-src --toolchain {{ NIGHTLY_TOOLCHAIN }}

nightly-install-rustfmt: nightly-toolchain
    rustup component add rustfmt --toolchain {{ NIGHTLY_TOOLCHAIN }}

nightly-install-clippy: stable-toolchain
    rustup component add clippy --toolchain {{ NIGHTLY_TOOLCHAIN }}

fixup: nightly-toolchain
    cargo clippy --allow-dirty --no-deps -p maplibre --fix
    cargo clippy --allow-dirty --no-deps -p maplibre-winit --fix
    cargo clippy --allow-dirty --no-deps -p maplibre-demo --fix
    cargo clippy --allow-dirty --no-deps -p benchmarks --fix
    # Web
    RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN cargo clippy --allow-dirty --no-deps -p web --target wasm32-unknown-unknown --fix
    RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN RUSTFLAGS='-C target-feature=+atomics,+bulk-memory,+mutable-globals --cfg=web_sys_unstable_apis' cargo clippy --allow-dirty --no-deps -p web --target wasm32-unknown-unknown --fix -Z build-std=std,panic_abort
    RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN cargo clippy --allow-dirty --no-deps -p maplibre --target wasm32-unknown-unknown --fix
    RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN cargo clippy --allow-dirty --no-deps -p maplibre-winit --target wasm32-unknown-unknown --fix
    # Android
    env "AR_x86_64-linux-android=$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar" "CC_x86_64-linux-android=$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin/x86_64-linux-android30-clang" RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN cargo clippy --allow-dirty --no-deps -p maplibre --target x86_64-linux-android --fix
    env "AR_x86_64-linux-android=$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar" "CC_x86_64-linux-android=$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin/x86_64-linux-android30-clang" RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN cargo clippy --allow-dirty --no-deps -p maplibre-winit --target x86_64-linux-android --fix
    env "AR_x86_64-linux-android=$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin/llvm-ar" "CC_x86_64-linux-android=$ANDROID_NDK_ROOT/toolchains/llvm/prebuilt/linux-x86_64/bin/x86_64-linux-android30-clang" RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN cargo clippy --allow-dirty --no-deps -p maplibre-android --target x86_64-linux-android --fix
    # macOS/iOS
    cargo clippy --allow-dirty --no-deps -p maplibre-ffi --fix
    cargo clippy --allow-dirty --no-deps -p maplibre-mobile --fix
    # TODO check maplibre and maplibre-winit for apple targets

check PROJECT ARCH: stable-install-clippy
    cargo clippy --no-deps -p {{ PROJECT }} --target {{ ARCH }}

nightly-check PROJECT ARCH FEATURES: nightly-toolchain nightly-install-clippy
    export RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN && cargo clippy --no-deps -p {{ PROJECT }} --features "{{ FEATURES }}" --target {{ ARCH }}

test PROJECT ARCH:
    cargo test -p {{ PROJECT }} --target {{ ARCH }}

# language=bash
benchmark:
    #!/usr/bin/env bash
    set -euxo pipefail
    if ! command -v cargo-criterion &> /dev/null; then
      echo "cargo criterion could not be found. Install it with 'cargo install cargo-criterion'"
      exit 1
    fi
    cargo criterion -p benchmarks

fmt: nightly-install-rustfmt
    export RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN && cargo fmt
    {{ just_executable() }} --fmt --unstable

fmt-check: nightly-install-rustfmt
    export RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN && cargo fmt -- --check

web-install PROJECT:
    cd web/{{ PROJECT }} && npm install

# Example: just web-lib build
# Example: just web-lib build-webgl
# Example: just web-lib watch

# Example: just web-lib watch-webgl
web-lib TARGET *FLAGS: nightly-toolchain (nightly-targets "wasm32-unknown-unknown") (web-install "lib")
    export RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN && cd web/lib && npm run {{ TARGET }} -- {{ FLAGS }}

# Examples:  just web-demo start   or   just web-demo build
web-demo TARGET *FLAGS: (web-install "demo")
    cd web/demo && npm run {{ TARGET }} -- {{ FLAGS }}

web-test FEATURES: nightly-toolchain (nightly-targets "wasm32-unknown-unknown")
    export RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN && cargo test -p web --features "{{ FEATURES }}" --target wasm32-unknown-unknown

web-visual-diff *FLAGS:
    node scripts/browser-visual-diff.mjs {{ FLAGS }}

#profile-bench:
# cargo flamegraph --bench render -- --bench

build-android: build-android-lib build-android-demo

ensure-android-toolchain: nightly-toolchain (nightly-targets "x86_64-linux-android" "aarch64-linux-android")

build-android-lib: ensure-android-toolchain print-android-env
    cd android/gradle && ./gradlew :lib:assembleDebug

build-android-demo: ensure-android-toolchain print-android-env
    cd android/gradle && ./gradlew :demo:assembleDebug

install-android-demo: ensure-android-toolchain print-android-env
    cd android/gradle && ./gradlew :demo:installDebug

test-android TARGET: nightly-toolchain print-android-env
    export RUSTUP_TOOLCHAIN=$NIGHTLY_TOOLCHAIN && cargo test -p maplibre-android --target {{ TARGET }} -Z build-std=std,panic_abort

# language=bash
print-android-env:
    #!/usr/bin/env bash
    set -euxo pipefail
    echo "ANDROID_HOME: $ANDROID_HOME"
    echo "ANDROID_SDK_ROOT: $ANDROID_SDK_ROOT"
    echo "ANDROID_NDK_ROOT: $ANDROID_NDK_ROOT"

ensure-apple-toolchain: stable-toolchain (stable-targets "aarch64-apple-darwin" "x86_64-apple-darwin" "aarch64-apple-ios" "aarch64-apple-ios-sim")

build-maplibrekit-xcframework:
    ./scripts/build-maplibrekit-xcframework.sh

test-maplibrekit:
    cd apple/MapLibreKit && swift test

# visionOS is a tier 3 target; apple/visionos pins the nightly that builds std from source.
check-visionos:
    cd apple/visionos && cargo check --target aarch64-apple-visionos-sim
    cd apple/visionos && cargo check --target aarch64-apple-visionos
    cd apple/visionos && cargo clippy --all-targets -- -D warnings

book-serve:
    cd docs && ./generate-summary.sh && mdbook serve

# language=bash
extract-tiles:
    #!/usr/bin/env bash
    set -euxo pipefail
    if ! command -v tilelive-copy &> /dev/null; then
      echo "tilelive-copy could not be found. Install it with 'yarn global add @mapbox/tilelive @mapbox/mbtiles'"
      exit 1
    fi
    # Bounds copied from https://boundingbox.klokantech.com/
    tilelive-copy \
      --minzoom=12 --maxzoom=12 \
      --bounds="11.395769,48.083436,11.618242,48.220866" \
      test-data/europe_germany-2020-02-13-openmaptiles-v3.12.1.mbtiles test-data/munich-12.mbtiles
    tilelive-copy \
      --minzoom=15 --maxzoom=15 \
      --bounds="11.395769,48.083436,11.618242,48.220866" \
      test-data/europe_germany-2020-02-13-openmaptiles-v3.12.1.mbtiles test-data/munich-15.mbtiles

# Requires a desktop display and a presentation-capable GPU.
window-lifecycle-test:
    cargo test -p maplibre-winit --features window-lifecycle-test,maplibre/thread-safe-futures --test lifecycle --test reset
