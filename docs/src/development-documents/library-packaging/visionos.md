# visionOS

The crate [`apple/visionos`](https://github.com/luofang34/maplibre-rs-experimental/tree/main/apple/visionos)
packages the map as a static C library, `libmaplibre_visionos.a`, for apps that draw with
CompositorServices on Apple Vision Pro. The app owns the frame loop: it calls the map once per
frame, and the map draws every eye straight into the Metal textures the app gives it.

This repository has no host app for the library.

## Building

The crate is a Cargo workspace of its own. You need Xcode with the visionOS platform, the protobuf
compiler `protoc` (`brew install protobuf`), and a nightly Rust toolchain with `rust-src`, because the
standard library is built from source for these targets. `rust-toolchain.toml` and
`.cargo/config.toml` in `apple/visionos` set the toolchain up.

```bash
# Check both targets and run Clippy:
just check-visionos

# Build the library for the simulator, then for the device:
cd apple/visionos
cargo build --release
cargo build --release --target aarch64-apple-visionos
```

## C interface

[`maplibre_visionos.h`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/apple/visionos/maplibre_visionos.h)
declares every function. The main ones are:

* `maplibre_visionos_create` makes a map from a style JSON and returns `NULL` when it cannot.
  `maplibre_visionos_destroy` frees it.
* `maplibre_visionos_render_frame` draws all eyes of a frame. A `MaplibreVisionOSPlacement` says where
  the map stands in the room, so a globe on a table and a full-size landscape use the same call.
* `maplibre_visionos_render_orbit` and `maplibre_visionos_render_globe_pose` draw a single view from a
  map camera, for example for a window.
* `maplibre_visionos_command_queue` returns the Metal queue the map submits to. Work the app submits
  to the same queue runs after the map's work.
* `maplibre_visionos_set_available_memory` tells the map how much memory the app may still use.

## Checking a still scene

When the app passes a cache directory, the map writes its log to `maplibre.log` in that directory.
`scripts/check-immersive-stability.py` reads the log of a session in which the camera stands still. It
fails when the camera moved, when the geometry of the map or its labels changed, when loading did not
finish, when detailed terrain is missing, or when the map logged an error. Use a debug build of the
library, because release builds log only warnings and errors:

```bash
python3 scripts/check-immersive-stability.py maplibre.log
```
