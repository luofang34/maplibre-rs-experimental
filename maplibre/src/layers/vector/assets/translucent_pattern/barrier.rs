//! Pluggable proximity/fade barrier uniform provider for patterned translucent extrusions.

use std::sync::Arc;

use crate::style::Style;

/// Optional GPU barrier uniforms uploaded alongside translucent pattern layer uniforms.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct TranslucentBarrierUniforms {
    /// `[origin_x, origin_y, origin_alt_m, meters_per_merc]` reference coordinates.
    pub origin: [f32; 4],
    /// `[ve_mps, vn_mps, vu_mps, enabled]` closing velocity and enable flag.
    pub velocity: [f32; 4],
    /// `[stop_h_m, warn_h_m, stop_v_m, warn_v_m]` horizontal/vertical fade envelope.
    pub envelope: [f32; 4],
}

impl TranslucentBarrierUniforms {
    /// Bitwise cache key for change detection.
    pub(super) fn cache_key(self) -> [u32; 12] {
        let mut out = [0_u32; 12];
        for (idx, val) in self
            .origin
            .into_iter()
            .chain(self.velocity)
            .chain(self.envelope)
            .enumerate()
        {
            if let Some(slot) = out.get_mut(idx) {
                *slot = val.to_bits();
            }
        }
        out
    }
}

/// Supplies [`TranslucentBarrierUniforms`] from the active [`Style`] or external host state.
pub trait TranslucentBarrierProvider: Send + Sync + 'static {
    /// Computes barrier uniforms for the current frame and `style`.
    fn barrier_uniforms(&self, style: &Style) -> TranslucentBarrierUniforms;
}

/// `World` resource storing the active [`TranslucentBarrierProvider`].
pub struct TranslucentBarrierHook(pub Arc<dyn TranslucentBarrierProvider>);

fn global_state_f32(style: &Style, key: &str) -> Option<f32> {
    let val = style.global_state_value(key).as_f64()?;
    val.is_finite().then_some(val as f32)
}

/// Default provider mapping the `airspace-barrier-*` style `global-state` keys.
#[derive(Clone, Copy, Debug, Default)]
pub struct AirspaceBarrierProvider;

impl TranslucentBarrierProvider for AirspaceBarrierProvider {
    fn barrier_uniforms(&self, style: &Style) -> TranslucentBarrierUniforms {
        let (Some(mx), Some(my), Some(alt), Some(mpm)) = (
            global_state_f32(style, "airspace-barrier-merc-x"),
            global_state_f32(style, "airspace-barrier-merc-y"),
            global_state_f32(style, "airspace-barrier-alt-m"),
            global_state_f32(style, "airspace-barrier-mpm"),
        ) else {
            return TranslucentBarrierUniforms::default();
        };
        let stop_h = global_state_f32(style, "airspace-barrier-stop-h").unwrap_or(0.0);
        let warn_h = global_state_f32(style, "airspace-barrier-warn-h").unwrap_or(0.0);
        let stop_v = global_state_f32(style, "airspace-barrier-stop-v").unwrap_or(0.0);
        let warn_v = global_state_f32(style, "airspace-barrier-warn-v").unwrap_or(0.0);
        if mpm <= 0.0 || warn_h <= 0.0 {
            return TranslucentBarrierUniforms::default();
        }
        let ve = global_state_f32(style, "airspace-barrier-ve").unwrap_or(0.0);
        let vn = global_state_f32(style, "airspace-barrier-vn").unwrap_or(0.0);
        let vu = global_state_f32(style, "airspace-barrier-vu").unwrap_or(0.0);
        TranslucentBarrierUniforms {
            origin: [mx, my, alt, mpm],
            velocity: [ve, vn, vu, 1.0],
            envelope: [
                stop_h.max(0.0),
                warn_h.max(stop_h + 1.0),
                stop_v.max(0.0),
                warn_v.max(stop_v + 1.0),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{AirspaceBarrierProvider, TranslucentBarrierProvider};
    use crate::style::Style;

    #[test]
    fn barrier_uniforms_read_global_state() {
        let mut style = Style::default();
        style.set_global_state("airspace-barrier-merc-x", json!(0.294));
        style.set_global_state("airspace-barrier-merc-y", json!(0.376));
        style.set_global_state("airspace-barrier-alt-m", json!(450.0));
        style.set_global_state("airspace-barrier-mpm", json!(30_000_000.0));
        style.set_global_state("airspace-barrier-ve", json!(50.0));
        style.set_global_state("airspace-barrier-vn", json!(-10.0));
        style.set_global_state("airspace-barrier-vu", json!(2.0));
        style.set_global_state("airspace-barrier-stop-h", json!(400.0));
        style.set_global_state("airspace-barrier-warn-h", json!(1800.0));
        style.set_global_state("airspace-barrier-stop-v", json!(60.0));
        style.set_global_state("airspace-barrier-warn-v", json!(250.0));
        let u = AirspaceBarrierProvider.barrier_uniforms(&style);
        assert_eq!(u.velocity[3], 1.0);
        assert_eq!(u.origin[3], 30_000_000.0);
        assert_eq!(u.envelope, [400.0, 1800.0, 60.0, 250.0]);
    }
}
