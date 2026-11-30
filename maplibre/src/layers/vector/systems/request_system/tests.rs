use super::overscaled_zoom_is_current;
use crate::style::Style;

#[test]
fn overscaled_zoom_stays_current_on_zoom_down_unless_filter_or_maxzoom_requires_relayout() {
    let style: Style = serde_json::from_str(
        r#"{
            "version": 8,
            "sources": {},
            "layers": [
                {
                    "id": "building-3d",
                    "type": "fill-extrusion",
                    "source": "openmaptiles",
                    "source-layer": "building",
                    "minzoom": 14,
                    "paint": { "fill-extrusion-opacity": 0.8 }
                },
                {
                    "id": "poi-z15",
                    "type": "symbol",
                    "source": "openmaptiles",
                    "source-layer": "poi",
                    "minzoom": 15,
                    "paint": { "text-opacity": 1.0 }
                }
            ]
        }"#,
    )
    .expect("style parses");

    assert!(overscaled_zoom_is_current(&style, 15, 14));
    assert!(!overscaled_zoom_is_current(&style, 14, 15));

    let with_maxzoom: Style = serde_json::from_str(
        r##"{
            "version": 8,
            "sources": {},
            "layers": [
                {
                    "id": "mid-only",
                    "type": "fill",
                    "source": "openmaptiles",
                    "source-layer": "landuse",
                    "minzoom": 12,
                    "maxzoom": 15,
                    "paint": { "fill-color": "#abcdef" }
                }
            ]
        }"##,
    )
    .expect("style parses");
    assert!(!overscaled_zoom_is_current(&with_maxzoom, 15, 14));

    let with_zoom_filter: Style = serde_json::from_str(
        r##"{
            "version": 8,
            "sources": {},
            "layers": [
                {
                    "id": "filtered",
                    "type": "line",
                    "source": "openmaptiles",
                    "source-layer": "road",
                    "filter": ["all", [">=", ["zoom"], 15]],
                    "paint": { "line-color": "#000000" }
                }
            ]
        }"##,
    )
    .expect("style parses");
    assert!(!overscaled_zoom_is_current(&with_zoom_filter, 15, 14));
}
