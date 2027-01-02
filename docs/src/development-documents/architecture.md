# Architecture

`maplibre` is structured as a modular, data-oriented rendering engine tailored specifically to slippy-map tile pyramids, 3D terrain, planetary globes, and stereo XR views. Every major subsystem lives inside [`maplibre/src/`](https://github.com/luofang34/maplibre-rs-experimental/tree/main/maplibre/src) without `unsafe` code (`#![forbid(unsafe_code)]` covers the whole crate) and with strict fallible error propagation across initialization and frame execution.

```mermaid
flowchart LR
    Host["Host (winit / Web / Headless / visionOS)"] --> Handle["MapHandle / Map"]
    Handle --> Schedule["Schedule (Ordered Stages)"]
    Schedule --> World["TCS World (Resources + Tiles)"]
    Schedule --> APC["AsyncProcedureCall (Workers)"]
    APC --> Loader["SourceClient & SharedLoader"]
    APC -->|Transferables| World
    Schedule --> Graph["RenderGraph & UploadQueue"]
    Graph --> WGPU["wgpu (Metal / Vulkan / DX12 / WebGPU / WebGL2)"]
```

## 1. Tile Component System (`maplibre::tcs`)

Early prototypes experimented with general-purpose Entity-Component-System (ECS) frameworks, which added archetype fragmentation and indirection without matching the natural key of a map engine: **hierarchical tile coordinates** (`WorldTileCoords`).

`maplibre::tcs` replaces generic ECS storage with a domain-specific **Tile Component System (TCS)**:

- **`World`** pairs two stores under one ownership root:
  - **`Resources`** — singleton typed state (`ViewState`, `Style`, `WgpuTileViewPattern`, `TerrainResources`, `FrameTimings`, lighting, global state) keyed by `TypeId`.
  - **`Tiles`** — per-tile typed `TileComponent` attachments (`VectorLayerBucketComponent`, `SymbolLayersDataComponent`, `RasterLayersDataComponent`, `DemLayersComponent`) indexed by `WorldTileCoords` inside a spatial quadtree/pyramid (`tcs::pyramid`).
- **Borrow-checked queries**: `query` and `query_mut` lend one value or a tuple of values. A query that borrows a type mutably and again in the same tuple returns `None`, so values never alias, without unsafe code.
- **Typed errors**: every system implements `System` (`fn run(&mut self, context: &mut MapContext) -> Result<(), SystemError>`), returning structured failures rather than panicking.

## 2. `Schedule`, Stages, and Fallible `Plugin`s

Frame execution is driven by [`Schedule`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/maplibre/src/engine/schedule.rs), an ordered list of labeled [`Stage`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/maplibre/src/engine/schedule.rs)s operating on [`MapContext`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/maplibre/src/engine/context.rs) (`World`, `Style`, `ViewState`, `Renderer`).

### Default Frame Stages (`RenderStageLabel`)

`RenderPlugin` installs seven deterministic stages in `Schedule`:

1. **`Input`** — applies host viewport/cursor input, drains `MapCommands` from `MapHandle`s, and advances camera flights (`fly_to` / `ease_to`) so every downstream system observes the resolved `ViewState` (or stereo `XrFrame` / multi-view slot).
2. **`Request`** — computes the visible tile covering (including globe horizon culling, terrain elevation bounds, XR frustum union, and flight `PrefetchView`), dispatches missing vector/raster/DEM fetches through `AsyncProcedureCall`, and ingests completed worker results into `World.tiles`.
3. **`Prepare`** — creates or resizes GPU attachments, compiles the shaders and pipelines that are needed, prepares glyph/sprite atlases, and writes per-frame view/globe/lighting uniforms.
4. **`Queue`** — uploads newly arrived vertex/index/instance/texture payloads through `UploadQueue` and populates [`RenderPhase`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/maplibre/src/engine/render/passes/render_phase.rs) queues (`TileMaskItem`, `LayerItem`, `TranslucentItem`, `DrapePhase`).
5. **`PhaseSort`** — sorts phase items into deterministic MapLibre layer and depth order and harvests completed GPU timestamp queries (`gpu_timer`).
6. **`Render`** — executes [`RenderGraph`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/maplibre/src/engine/render/passes/graph.rs) passes, submits command buffers, and presents swapchain or eye targets.
7. **`Cleanup`** — marked with `Schedule::run_after_failure` so per-frame phase queues are cleared and out-of-budget tiles are evicted even if an earlier stage returned a `StageError`.

### Fallible Plugin Composition (`Plugin<E>`)

Capabilities are modularized behind [`Plugin<E>`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/maplibre/src/world/plugin.rs):

```rust,ignore
pub trait Plugin<E: Environment> {
    fn build(
        &self,
        schedule: &mut Schedule,
        kernel: Rc<Kernel<E>>,
        world: &mut World,
        renderer: &mut Renderer,
    ) -> Result<(), PluginError>;
}
```

Hosts (`maplibre_winit::default_plugins`, `web`, `HeadlessMap`) inspect the `Style` and install only the plugins needed (`RenderPlugin`, `BackgroundPlugin`, `VectorPlugin`, `SdfPlugin`, `HeatmapPlugin`, `RasterPlugin`, `HillshadePlugin`, `TerrainPlugin`, `NavigationHudPlugin`, `DebugPlugin`). Missing prerequisite stages, render-graph edges, or GPU allocation failures surface cleanly as `PluginError`.

## 3. GPU Architecture: `RenderGraph`, `BufferPool`, and `UploadQueue`

- **`RenderGraph`** orders render passes explicitly by slot dependencies:
  - **`DrapePassNode`** *(when 3D terrain is active)* renders drapeable fill, line, raster, hillshade, and color-relief layers into pooled per-tile offscreen textures (`DrapePhase`).
  - **`MainPassNode`** renders sky/starfield/atmosphere, terrain meshes or stencil-masked 2D/globe tiles, 3D fill-extrusions, circles, heatmaps, and crisp screen-space SDF symbols/labels.
  - **`DepthCopyNode` & `TranslucentPassNode`** copy resolved depth when needed and composite order-dependent translucent overlays. Layers a host draws itself (`CustomStyleLayer`) keep their place in the style's layer order.
- **`BufferPool`** sub-allocates tile vertex, index, and feature-paint slices inside large backing `wgpu::Buffer` arenas, avoiding per-tile buffer allocation churn and minimizing bind-group switches.
- **Counted `UploadQueue`**: `Renderer` wraps `wgpu::Queue` inside [`UploadQueue`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/maplibre/src/engine/render/gpu/upload_queue.rs), which atomically counts every byte written via `write_buffer`, `write_texture`, `create_buffer_init`, and `create_texture_with_data`. Direct calls to uncounted `wgpu::Queue` upload methods are denied in the crate by `maplibre/clippy.toml`, ensuring frame traces and upload budgets remain exact.
- **In-place GPU style & state refresh**: style mutations (`set_paint_property`, `set_layout_property`, `set_filter`, `set_feature_state`, `set_global_state`) classify what changed (`style::mutation`). Data-driven paint and feature-state updates re-evaluate only the affected per-feature paint attributes and rewrite their `BufferPool` ranges via `UploadQueue`—without re-fetching or re-tessellating tile geometry.

## 4. Source I/O, `ResourceLoader`, and `AsyncProcedureCall` (`APC`)

`Kernel<E>` decouples the engine from the host OS or browser through the [`Environment`](https://github.com/luofang34/maplibre-rs-experimental/blob/main/maplibre/src/engine/environment.rs) trait:

- **`ResourceLoader` & `SourceClient`** (`maplibre::io`): deduplicates in-flight HTTP, `pmtiles://`, `asset://`, and inline data requests across the map thread and all worker threads (`SharedLoader`), applying bounded concurrency (`tile_backpressure`) and exponential retry (`tile_retry`).
- **`AsyncProcedureCall` (`APC`)**: offloads CPU-heavy MVT/MLT decoding, GeoJSON clustering, expression pre-evaluation, polygon and line tessellation (`earcut` for polygons, `lyon` for lines and as the fallback), glyph SDF rasterization, and `raster-dem` decoding off the render thread:
  - **Native (`SchedulerAsyncProcedureCall`)**: schedules tasks onto a multi-threaded Tokio pool and passes decoded Rust structs (`DefaultVectorTransferables`, `DefaultDemTransferables`) back with zero serialization overhead.
  - **Web (`wasm32`)**: dispatches jobs to Web Workers. In single-threaded builds a worker writes its geometry into a compact little-endian buffer (`FlatBufferTransferable`, which despite its name holds no FlatBuffers) and transfers the `ArrayBuffer` without a copy. In multithreaded builds the workers share memory, so they use the native path.

## 5. `HeadlessMap`, Multi-View, 3D Terrain, Atmosphere & Stereo XR

- **`HeadlessMap` & Multi-View** (`maplibre::headless`): drives deterministic offscreen rendering, shares immutable decoded tiles, sprites, glyphs, and compiled GPU pipelines across independent map worlds via `SharedMapAssets`, and renders multiple synchronized camera slots (`MultiViewFrame`, `ViewSlotId`) in a single tick.
- **3D Terrain (`maplibre::terrain`)**: decodes Mapbox and Terrarium `raster-dem` tiles into `GpuDemPool`, stitches level-of-detail seams with `backfill_neighbours` and configurable `TerrainSkirts`, closes polar caps on globes via `PolarPoleElevations`, drapes vector/raster layers via RTT caching (`DrapeBudget`), and supports exact CPU elevation queries and ray-terrain intersection (`TerrainHit`, `sightline`).
- **Globe, Atmosphere & Celestial (`maplibre::projection`, `maplibre::celestial`, `maplibre::starfield`)**: smoothly transitions between Web Mercator and 3D `Globe` projection, shading atmospheric limb scattering, twilight bands, solar/lunar discs, eclipses, and Hipparcos starfields in ECEF coordinates.
- **Stereo XR (`maplibre::render::xr` & `apple/visionos`)**: evaluates tile coverings across the union of left and right eye frustums (`XrFrame`, `ScenePlacement`) and renders stereo colour + reverse-Z `Depth32Float` eye targets directly into host Metal textures.
