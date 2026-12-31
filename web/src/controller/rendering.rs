//! Directional shadow configuration and memory reclamation commands for [`MapController`].

use maplibre::render::shadow::ShadowConfig;
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;

use super::{
    flatten,
    options::{read, FromJsJson},
    rejected, settle, settle_call, with_controller_handle, MapController,
};
use crate::error::JSError;

#[derive(Clone, Copy, Debug, PartialEq)]
struct ShadowConfigInput(ShadowConfig);

fn read_unit_f32(
    obj: &Map<String, Value>,
    key: &str,
    alias: Option<&str>,
) -> Result<Option<f32>, serde_json::Error> {
    let raw = obj.get(key).or_else(|| alias.and_then(|k| obj.get(k)));
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let num = value
                .as_f64()
                .ok_or_else(|| serde::de::Error::custom(format!("{key}: expected number")))?;
            if !num.is_finite() || !(0.0..=1.0).contains(&num) {
                return Err(serde::de::Error::custom(format!(
                    "{key}: expected finite number in [0, 1]"
                )));
            }
            Ok(Some(num as f32))
        }
    }
}

fn read_positive_f32(
    obj: &Map<String, Value>,
    key: &str,
    alias: Option<&str>,
) -> Result<Option<f32>, serde_json::Error> {
    let raw = obj.get(key).or_else(|| alias.and_then(|k| obj.get(k)));
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let num = value
                .as_f64()
                .ok_or_else(|| serde::de::Error::custom(format!("{key}: expected number")))?;
            if !num.is_finite() || num <= 0.0 {
                return Err(serde::de::Error::custom(format!(
                    "{key}: expected positive finite number"
                )));
            }
            Ok(Some(num as f32))
        }
    }
}

fn read_u32(obj: &Map<String, Value>, key: &str) -> Result<Option<u32>, serde_json::Error> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let raw = value.as_u64().ok_or_else(|| {
                serde::de::Error::custom(format!("{key}: expected non-negative integer"))
            })?;
            u32::try_from(raw)
                .map(Some)
                .map_err(|_| serde::de::Error::custom(format!("{key}: exceeds u32 range")))
        }
    }
}

impl FromJsJson for ShadowConfigInput {
    fn from_json_value(value: &Value) -> Result<Self, serde_json::Error> {
        let Some(obj) = value.as_object() else {
            return Err(serde::de::Error::custom("shadow config: expected object"));
        };
        let mut config = ShadowConfig::default();
        if let Some(enabled) = obj.get("enabled").filter(|v| !v.is_null()) {
            config.enabled = enabled
                .as_bool()
                .ok_or_else(|| serde::de::Error::custom("enabled: expected boolean"))?;
        }
        if let Some(strength) = read_unit_f32(obj, "strength", None)? {
            config.strength = strength;
        }
        if let Some(resolution) = read_u32(obj, "resolution")? {
            config.resolution = resolution;
        }
        if let Some(max_distance_m) =
            read_positive_f32(obj, "maxDistanceM", Some("max_distance_m"))?
        {
            config.max_distance_m = max_distance_m;
        }
        if let Some(ambient_floor) = read_unit_f32(obj, "ambientFloor", Some("ambient_floor"))? {
            config.ambient_floor = ambient_floor;
        }
        Ok(Self(config))
    }
}

#[wasm_bindgen]
impl MapController {
    /// Enables or disables 2-cascade directional shadows while preserving other shadow settings.
    #[wasm_bindgen(js_name = setShadowsEnabled)]
    pub fn set_shadows_enabled(&self, enabled: bool) -> js_sys::Promise {
        settle_call!(self, |map| {
            map.set_shadows_enabled(enabled);
            Ok::<_, JSError>(())
        })
    }

    /// Replaces the 2-cascade directional shadow configuration for subsequent frames.
    #[wasm_bindgen(js_name = setShadowConfig)]
    pub fn set_shadow_config(&self, config: JsValue) -> js_sys::Promise {
        match read::<ShadowConfigInput>(&config, "shadow config") {
            Ok(ShadowConfigInput(cfg)) => settle_call!(self, |map| {
                map.set_shadow_config(cfg);
                Ok::<_, JSError>(())
            }),
            Err(error) => rejected(error),
        }
    }

    /// Evicts off-screen cached tiles and releases spare GPU and CPU caches.
    #[wasm_bindgen(js_name = reduceMemoryUse)]
    pub fn reduce_memory_use(&self) -> js_sys::Promise {
        settle_call!(self, |map| {
            map.reduce_memory_use();
            Ok::<_, JSError>(())
        })
    }
}
