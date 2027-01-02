# Supported Platforms

`maplibre` runs across desktop, browser, mobile, spatial/XR, and headless server environments on top of `wgpu`.

## Platform Matrix

| Platform | Crate / Target | Graphics Backend | Async & Worker Model | CI Status |
| --- | --- | --- | --- | --- |
| **Linux** | `maplibre-winit`, `maplibre-demo` (`x86_64` / `aarch64`) | Vulkan, OpenGL ES (`wgpu`) | Multi-threaded Tokio + `reqwest` (`SharedLoader`) | Tested on every PR (Vulkan + validation layers + Lavapipe conformance) |
| **macOS** | `maplibre-winit`, `maplibre-demo` (`aarch64` / `x86_64`) | Metal | Multi-threaded Tokio + `reqwest` (`SharedLoader`) | Tested on every PR (`macos-15` with Metal shader & debug validation) |
| **Windows** | `maplibre-winit`, `maplibre-demo` (`x86_64`) | DirectX 12, Vulkan | Multi-threaded Tokio + `reqwest` (`SharedLoader`) | Built and tested in CI |
| **Web (Wasm)** | `web` (`wasm32-unknown-unknown`) | WebGPU (default) and WebGL2 (`--features web-webgl`) | Browser `fetch` + Web Workers (transferred `ArrayBuffer`s, or shared memory in multithreaded builds) | Built, dependency-audited (`cargo evidence gate`), and tested in headless browsers |
| **visionOS** | `apple/visionos` (`aarch64-apple-visionos`, `aarch64-apple-visionos-sim`) | Shared `MTLDevice` / `MTLCommandQueue` + CompositorServices stereo `MTLTexture` targets | Tokio worker pool + disk/bundle `SharedLoader` | Checked & clippy-gated on `macos-15` (`build-visionos`) |
| **iOS** | `maplibre-mobile` in the Swift package `MapLibreKit` (`aarch64-apple-ios`, `aarch64-apple-ios-sim`) | Metal (`.xcframework`) | Multi-threaded Tokio + `reqwest` | Library built on every PR; the package is tested on macOS |
| **Android** | `android` (`aarch64-linux-android` / `arm64-v8a`, `x86_64-linux-android` / `x86_64`; `minSdk 23`) | Vulkan, OpenGL ES 3.1+ (`ndk` / JNI) | Multi-threaded Tokio + `reqwest` | Built in Android packaging workflow |
| **Headless / Server** | `maplibre` (`--features headless`) | Offscreen Vulkan (including Mesa Lavapipe software rasterizer), Metal, DX12, or shared `HostGpu` | Deterministic settle loop + optional `SharedMapAssets` across worlds | Unit and integration tests, and the MapLibre render and query tests, on every PR |

## Feature Flags (`maplibre`)

A host that wants less turns the defaults off with `default-features = false` and names the features it
needs. Without `native-io` the crate builds without the native HTTP and TLS crates.

| Feature | Default | Purpose |
| --- | --- | --- |
| `native-io` | yes | Tokio scheduler and Reqwest HTTP client with a disk cache on native targets; without it the host supplies its own scheduler and loader |
| `sqlite` | yes | `mbtiles://` archives and the offline store on native targets |
| `raster` | yes | Raster layers |
| `geojson` | yes | GeoJSON sources, inline or by URL, with clustering |
| `mlt` | yes | MapLibre Tiles next to Mapbox Vector Tiles |
| `pmtiles` | yes | `pmtiles://` archives, read by byte range |
| `locale` | yes | Collation and number formatting by language on native targets; browsers use `Intl` |
| `font-shaping` | yes | Glyphs and OpenType shaping from font files, including WOFF2 |
| `svg-sprites` | yes | SVG icons and sprites |
| `webgpu` | yes | WebGPU backend for the browser |
| `web-webgl` | no | WebGL2 backend for the browser |
| `headless` | no | Offscreen rendering, readback and `HeadlessMap` |
| `experimental` | no | Celestial bodies, starfield and overlays |
| `chartpack` | no | `chartpack://` sources on native targets |
| `thread-safe-futures` | no | `Send` futures for multi-threaded native hosts |
| `trace` | no | Profiling spans: for Tracy on native targets, for the browser's profiler on the web |
| `embed-static-tiles` | no | Tiles embedded at build time |
