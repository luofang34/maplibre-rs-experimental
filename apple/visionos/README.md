# maplibre-visionos

A static C library that draws maplibre-rs maps in visionOS apps. `maplibre_visionos.h` is its
interface. The crate is a Cargo workspace of its own, outside the workspace of this repository.

You need Xcode with the visionOS platform and the protobuf compiler `protoc` (`brew install protobuf`).
`rust-toolchain.toml` selects the nightly toolchain and `rust-src`.

```sh
cd apple/visionos
cargo build --release                                  # simulator
cargo build --release --target aarch64-apple-visionos  # device
```

See the [visionOS page](../../docs/src/development-documents/library-packaging/visionos.md) for the
main functions and the checks.
