//! Height interpretation for 3D coordinates in GeoJSON sources.

use serde::{Deserialize, Serialize};

/// Vertical reference for optional Z coordinates in a GeoJSON source (`heightMode`).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GeoJsonHeightMode {
    /// Z values are heights in metres relative to sampled terrain elevation.
    #[serde(rename = "ground")]
    Ground,
    /// Z values are heights in metres above mean sea level / zero datum.
    #[serde(rename = "absolute")]
    Absolute,
}

impl GeoJsonHeightMode {
    /// Parses a JSON string value for `heightMode`.
    pub fn from_str_value(raw: &str) -> Option<Self> {
        match raw {
            "ground" => Some(Self::Ground),
            "absolute" => Some(Self::Absolute),
            _ => None,
        }
    }

    /// Compact wire encoding used in `MZ3D` containers.
    #[inline]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Absolute => 0,
            Self::Ground => 1,
        }
    }

    /// Restores [`Self`] from its compact wire byte.
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Absolute),
            1 => Some(Self::Ground),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::GeoJsonHeightMode;

    #[test]
    fn height_mode_round_trips_json_and_wire_byte() {
        for (mode, json, byte) in [
            (GeoJsonHeightMode::Absolute, "\"absolute\"", 0_u8),
            (GeoJsonHeightMode::Ground, "\"ground\"", 1_u8),
        ] {
            let encoded = serde_json::to_string(&mode).expect("serialize");
            assert_eq!(encoded, json);
            let decoded: GeoJsonHeightMode = serde_json::from_str(&encoded).expect("deserialize");
            assert_eq!(decoded, mode);
            assert_eq!(mode.to_u8(), byte);
            assert_eq!(GeoJsonHeightMode::from_u8(byte), Some(mode));
        }
        assert_eq!(GeoJsonHeightMode::from_str_value("sea"), None);
        assert_eq!(GeoJsonHeightMode::from_u8(2), None);
    }
}
