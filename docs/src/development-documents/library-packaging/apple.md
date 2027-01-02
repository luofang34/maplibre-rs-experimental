# Apple

For iOS and macOS the map is packaged as the Swift package
[`apple/MapLibreKit`](https://github.com/luofang34/maplibre-rs-experimental/tree/main/apple/MapLibreKit).
It needs iOS 17 or macOS 14. [visionOS](./visionos.md) has a package of its own.

The package has two parts:

* `MapController` drives a map: camera, style, sources and drawing. UniFFI generates this Swift
  class from the Rust crate
  [`maplibre-mobile`](https://github.com/luofang34/maplibre-rs-experimental/tree/main/crates/maplibre-mobile).
* `MapLibreView` is a SwiftUI view with pan, pinch, rotate, tilt and tap gestures. It exists on iOS only.

## Building

You need the full Xcode, not only its Command Line Tools, as well as Rust and the protobuf compiler
`protoc` (`brew install protobuf`). The Rust library and the generated Swift code are not in the
repository, so build them before you open or build the package:

```bash
just build-maplibrekit-xcframework
just test-maplibrekit
```

The first command runs `scripts/build-maplibrekit-xcframework.sh`. It builds `maplibre-mobile` for
Apple silicon Macs, iOS devices and the iOS simulator on Apple silicon, generates the Swift bindings,
and packs the three libraries into `apple/build/MapLibreMobileFFI.xcframework`. The second command
builds the Swift package and runs its tests. CI does the same in `library-apple.yml`.
