//! Thread-safe UniFFI `MapController` wrapping [`maplibre_ffi::MapEngine`].

use maplibre_ffi::MapEngine;

use crate::types::{
    CameraPose, EdgePadding, GeoBounds, GeoPoint, MapConfig, MapProjection, MobileMapError,
    ViewportSize,
};

/// Thread-safe mobile map controller exported to Swift 6 and Kotlin via UniFFI.
#[derive(uniffi::Object)]
pub struct MapController {
    engine: MapEngine,
}

#[uniffi::export]
impl MapController {
    /// Creates a new map controller initialized with `config` and `style_json`.
    #[uniffi::constructor]
    pub fn new(config: MapConfig, style_json: String) -> Result<Self, MobileMapError> {
        Ok(Self {
            engine: MapEngine::create(config.into(), &style_json)?,
        })
    }

    /// Returns the current physical viewport size in pixels.
    pub fn dimensions(&self) -> ViewportSize {
        let (width, height) = self.engine.dimensions();
        ViewportSize { width, height }
    }

    /// Resizes the render target and updates `pixel_ratio`.
    pub fn resize(
        &self,
        width: u32,
        height: u32,
        pixel_ratio: f64,
    ) -> Result<(), MobileMapError> {
        Ok(self.engine.resize(width, height, pixel_ratio)?)
    }

    /// Reads the current camera pose.
    pub fn camera(&self) -> Result<CameraPose, MobileMapError> {
        Ok(self.engine.camera()?.into())
    }

    /// Jumps the camera immediately to `camera`.
    pub fn jump_to(&self, camera: CameraPose) -> Result<(), MobileMapError> {
        Ok(self.engine.set_camera(camera.into())?)
    }

    /// Smoothly animates the camera to `camera` over `duration_ms` milliseconds.
    pub fn fly_to(&self, camera: CameraPose, duration_ms: u32) -> Result<(), MobileMapError> {
        Ok(self.engine.fly_to(camera.into(), duration_ms)?)
    }

    /// Cancels any active camera flight where the camera currently sits.
    pub fn stop_flight(&self) -> Result<(), MobileMapError> {
        Ok(self.engine.stop_flight()?)
    }

    /// Fits the camera to frame `bounds` within logical-pixel `padding`.
    pub fn fit_bounds(
        &self,
        bounds: GeoBounds,
        padding: EdgePadding,
    ) -> Result<(), MobileMapError> {
        Ok(self.engine.fit_bounds(
            bounds.south,
            bounds.west,
            bounds.north,
            bounds.east,
            [padding.top, padding.right, padding.bottom, padding.left],
        )?)
    }

    /// Switches the root map projection (`Mercator`, `Globe`, or `VerticalPerspective`).
    pub fn set_projection(&self, projection: MapProjection) -> Result<(), MobileMapError> {
        Ok(self.engine.set_projection(projection.into())?)
    }

    /// Updates viewport padding insets in logical pixels without resizing the render target.
    pub fn set_padding(&self, padding: EdgePadding) -> Result<(), MobileMapError> {
        Ok(self
            .engine
            .set_padding(padding.top, padding.right, padding.bottom, padding.left)?)
    }

    /// Drags the map so the surface point under `(from_x, from_y)` moves under `(to_x, to_y)`.
    pub fn drag_screen(
        &self,
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
    ) -> Result<(), MobileMapError> {
        Ok(self.engine.drag_screen(from_x, from_y, to_x, to_y)?)
    }

    /// Pans the camera by logical pixel drag delta `(dx_px, dy_px)`.
    pub fn pan_by(&self, dx_px: f64, dy_px: f64) -> Result<(), MobileMapError> {
        Ok(self.engine.pan_by(dx_px, dy_px)?)
    }

    /// Zooms by `delta_zoom` anchored around logical pixel `(anchor_x, anchor_y)`.
    pub fn zoom_by(
        &self,
        delta_zoom: f64,
        anchor_x: f64,
        anchor_y: f64,
    ) -> Result<(), MobileMapError> {
        Ok(self.engine.zoom_by(delta_zoom, anchor_x, anchor_y)?)
    }

    /// Rotates camera bearing clockwise by `delta_bearing_deg` degrees.
    pub fn rotate_by(&self, delta_bearing_deg: f64) -> Result<(), MobileMapError> {
        Ok(self.engine.rotate_by(delta_bearing_deg)?)
    }

    /// Adjusts camera pitch by `delta_pitch_deg` degrees.
    pub fn pitch_by(&self, delta_pitch_deg: f64) -> Result<(), MobileMapError> {
        Ok(self.engine.pitch_by(delta_pitch_deg)?)
    }

    /// Unprojects logical screen coordinate `(x_px, y_px)` onto geographic coordinates.
    pub fn screen_to_lat_lon(
        &self,
        x_px: f64,
        y_px: f64,
    ) -> Result<Option<GeoPoint>, MobileMapError> {
        Ok(self
            .engine
            .screen_to_lat_lon(x_px, y_px)?
            .map(|(latitude, longitude)| GeoPoint {
                latitude,
                longitude,
            }))
    }

    /// Replaces the entire MapLibre Style JSON document while retaining the camera.
    pub fn set_style_json(&self, style_json: String) -> Result<(), MobileMapError> {
        Ok(self.engine.set_style_json(&style_json)?)
    }

    /// Sets a layer paint property from a JSON string (`"null"` restores default).
    pub fn set_paint_property_json(
        &self,
        layer_id: String,
        property_name: String,
        value_json: String,
    ) -> Result<(), MobileMapError> {
        Ok(self
            .engine
            .set_paint_property_json(&layer_id, &property_name, &value_json)?)
    }

    /// Sets a layer layout property from a JSON string (`"null"` restores default).
    pub fn set_layout_property_json(
        &self,
        layer_id: String,
        property_name: String,
        value_json: String,
    ) -> Result<(), MobileMapError> {
        Ok(self
            .engine
            .set_layout_property_json(&layer_id, &property_name, &value_json)?)
    }

    /// Sets or clears (`None` or `"null"`) a layer filter expression JSON string.
    pub fn set_filter_json(
        &self,
        layer_id: String,
        filter_json: Option<String>,
    ) -> Result<(), MobileMapError> {
        Ok(self
            .engine
            .set_filter_json(&layer_id, filter_json.as_deref())?)
    }

    /// Sets a layer's visibility (`"visible"` when `true`, `"none"` when `false`).
    pub fn set_layer_visibility(
        &self,
        layer_id: String,
        visible: bool,
    ) -> Result<(), MobileMapError> {
        Ok(self.engine.set_layer_visibility(&layer_id, visible)?)
    }

    /// Replaces an inline GeoJSON source synchronously on the map worker thread.
    pub fn set_geojson_source(
        &self,
        source_id: String,
        geojson_json: String,
    ) -> Result<(), MobileMapError> {
        Ok(self
            .engine
            .set_geojson_source_data(&source_id, &geojson_json)?)
    }

    /// Parses and indexes `geojson_json` off the map worker thread and swaps it in atomically.
    pub fn set_geojson_source_async(
        &self,
        source_id: String,
        geojson_json: String,
    ) -> Result<(), MobileMapError> {
        Ok(self
            .engine
            .set_geojson_source_async(&source_id, &geojson_json)?)
    }

    /// Merges JSON object `state_json` into runtime `feature-state` for `feature_id`.
    pub fn set_feature_state_json(
        &self,
        source: String,
        source_layer: Option<String>,
        feature_id: String,
        state_json: String,
    ) -> Result<(), MobileMapError> {
        Ok(self.engine.set_feature_state_json(
            &source,
            source_layer.as_deref(),
            &feature_id,
            &state_json,
        )?)
    }

    /// Removes runtime `feature-state` entries from `source` / optional `source_layer`.
    pub fn remove_feature_state(
        &self,
        source: String,
        source_layer: Option<String>,
        feature_id: Option<String>,
        state_key: Option<String>,
    ) -> Result<(), MobileMapError> {
        Ok(self.engine.remove_feature_state(
            &source,
            source_layer.as_deref(),
            feature_id.as_deref(),
            state_key.as_deref(),
        )?)
    }

    /// Adds or replaces a named sprite/icon image from straight-alpha RGBA8 pixels.
    pub fn add_image_rgba8(
        &self,
        image_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        pixel_ratio: f32,
        sdf: bool,
    ) -> Result<(), MobileMapError> {
        Ok(self
            .engine
            .add_image_rgba8(&image_id, width, height, &rgba, pixel_ratio, sdf)?)
    }

    /// Queries rendered features intersecting logical screen box `[min_x, min_y, max_x, max_y]`.
    pub fn query_rendered_features_json(
        &self,
        min_x: f64,
        min_y: f64,
        max_x: f64,
        max_y: f64,
        options_json: Option<String>,
    ) -> Result<String, MobileMapError> {
        Ok(self.engine.query_rendered_features_json(
            min_x,
            min_y,
            max_x,
            max_y,
            options_json.as_deref(),
        )?)
    }

    /// Whether the map has dirty state, animation, or pending tile work.
    pub fn needs_redraw(&self) -> Result<bool, MobileMapError> {
        Ok(self.engine.needs_redraw()?)
    }

    /// Whether the map has immediately actionable work ready to render right now.
    pub fn has_ready_work(&self) -> Result<bool, MobileMapError> {
        Ok(self.engine.has_ready_work()?)
    }

    /// Reports available process memory in bytes (`0` clears the cap).
    pub fn set_available_memory(&self, available_bytes: u64) -> Result<(), MobileMapError> {
        Ok(self.engine.set_available_memory(available_bytes)?)
    }

    /// Advances the frame clock by `dt_seconds` and draws one live frame without CPU readback.
    pub fn step_frame(&self, dt_seconds: f64) -> Result<(), MobileMapError> {
        Ok(self.engine.step_frame(dt_seconds)?)
    }

    /// Renders a live/settled frame and returns tightly packed RGBA8 bytes (`width * height * 4`).
    pub fn render_rgba8(&self) -> Result<Vec<u8>, MobileMapError> {
        Ok(self.engine.render_rgba8_vec()?)
    }

    /// Returns the raw `id<MTLCommandQueue>` address on Apple targets (`0` otherwise).
    pub fn metal_command_queue_address(&self) -> Result<u64, MobileMapError> {
        Ok(self.engine.metal_command_queue_ptr()? as u64)
    }

    /// Advances one live frame and returns the offscreen `id<MTLTexture>` address on Apple targets.
    pub fn render_metal_texture_address(&self, dt_seconds: f64) -> Result<u64, MobileMapError> {
        Ok(self.engine.render_metal_texture_ptr(dt_seconds)? as u64)
    }
}
