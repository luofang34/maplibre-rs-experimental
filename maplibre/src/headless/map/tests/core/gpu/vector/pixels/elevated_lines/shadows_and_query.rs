//! Shadow-casting and 3D projected picking tests for elevated lines.

use super::{
    base_style, build_map, dem_image, encode_mz3d, render_twice, tile_center, tile_ll, tile_z15,
    upload_pillar, upload_raw_tile_layers, TestResult, SIZE,
};
use crate::{
    coords::WorldTileCoords,
    render::{resolved_view::ResolvedFrameView, shadow::ShadowConfig},
    sdf::query::{QueryGeometry, QueryOptions},
    style::source::GeoJsonHeightMode,
};

const SHADOW_CFG: ShadowConfig = ShadowConfig {
    enabled: true,
    strength: 0.75,
    resolution: 1024,
    max_distance_m: 1200.0,
    ambient_floor: 0.25,
};

fn mean_luma(px: &[u8], xs: std::ops::Range<usize>, ys: std::ops::Range<usize>) -> f64 {
    let (mut sum, mut n) = (0.0, 0_usize);
    for y in ys {
        for x in xs.clone() {
            let off = (y * SIZE as usize + x) * 4;
            sum += (f64::from(px[off]) + f64::from(px[off + 1]) + f64::from(px[off + 2])) / 3.0;
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

async fn render_shadow_alignment(alignment: &str) -> TestResult<Vec<u8>> {
    let coords = tile_z15();
    let style = base_style(
        tile_center(coords),
        0.0,
        Some((270.0, 72.0)),
        1.0,
        "#e0e0e0",
        vec![serde_json::json!({
            "id": "beam", "type": "line", "source": "raised",
            "layout": {"line-pitch-alignment": alignment},
            "paint": {"line-color": "#2266cc", "line-width": 10}
        })],
    )?;
    let mut map = build_map(style, 0.0).await?;
    map.set_shadow_config(SHADOW_CFG);
    let [n_lon, n_lat] = tile_ll(coords, 2048.0, 1600.0);
    let [s_lon, s_lat] = tile_ll(coords, 2048.0, 2500.0);
    let mz3d = encode_mz3d(
        coords,
        GeoJsonHeightMode::Absolute,
        &[[n_lon, n_lat, 25.0], [s_lon, s_lat, 25.0]],
    )?;
    upload_raw_tile_layers(&mut map, coords, &mz3d, &["beam"])?;
    render_twice(&mut map)
}

#[test]
fn map_aligned_elevated_line_casts_shadow_and_viewport_does_not() -> TestResult {
    futures::executor::block_on(async {
        let map_px = render_shadow_alignment("map").await?;
        let (w_map, e_map) = (
            mean_luma(&map_px, 24..40, 40..88),
            mean_luma(&map_px, 88..104, 40..88),
        );
        assert!(
            e_map - w_map > 25.0,
            "map-aligned raised line must cast westward shadow: w={w_map:.1} e={e_map:.1}"
        );

        let vp_px = render_shadow_alignment("viewport").await?;
        let (w_vp, e_vp) = (
            mean_luma(&vp_px, 24..40, 40..88),
            mean_luma(&vp_px, 88..104, 40..88),
        );
        assert!(
            (e_vp - w_vp).abs() < 5.0,
            "viewport-aligned line must not cast shadow: w={w_vp:.1} e={e_vp:.1}"
        );
        Ok(())
    })
}

async fn render_line_behind_pillar(alignment: &str) -> TestResult<Vec<u8>> {
    let coords = tile_z15();
    let style = base_style(
        tile_center(coords),
        0.0,
        Some((270.0, 60.0)),
        1.0,
        "#e0e0e0",
        vec![
            serde_json::json!({
                "id": "line", "type": "line", "source": "raised",
                "layout": {"line-pitch-alignment": alignment},
                "paint": {"line-color": "#22cc66", "line-width": 14}
            }),
            serde_json::json!({
                "id": "unused", "type": "line", "source": "raised", "source-layer": "unused"
            }),
            serde_json::json!({
                "id": "pillar", "type": "fill-extrusion", "source": "pillars",
                "paint": {"fill-extrusion-height": ["get", "h"]}
            }),
        ],
    )?;
    let mut map = build_map(style, 0.0).await?;
    map.set_shadow_config(SHADOW_CFG);
    let [w_lon, w_lat] = tile_ll(coords, 800.0, 2048.0);
    let [e_lon, e_lat] = tile_ll(coords, 3200.0, 2048.0);
    let mz3d = encode_mz3d(
        coords,
        GeoJsonHeightMode::Absolute,
        &[[w_lon, w_lat, 8.0], [e_lon, e_lat, 8.0]],
    )?;
    upload_raw_tile_layers(&mut map, coords, &mz3d, &["line"])?;
    upload_pillar(&mut map, coords, 90.0)?;
    render_twice(&mut map)
}

#[test]
fn a_shadow_darkens_a_map_aligned_elevated_line_and_not_a_viewport_aligned_one() -> TestResult {
    futures::executor::block_on(async {
        let in_shadow = |px: &[u8]| mean_luma(px, 16..24, 62..66);
        let map_luma = in_shadow(&render_line_behind_pillar("map").await?);
        let viewport_luma = in_shadow(&render_line_behind_pillar("viewport").await?);
        assert!(
            map_luma < 60.0 && viewport_luma > 100.0,
            "only the map-aligned line must darken: map={map_luma:.1} viewport={viewport_luma:.1}"
        );
        Ok(())
    })
}

#[test]
fn query_rendered_features_picks_raised_line_and_respects_terrain() -> TestResult {
    futures::executor::block_on(async {
        let coords = tile_z15();
        let style = base_style(
            tile_center(coords),
            55.0,
            None,
            1.0,
            "#101010",
            vec![serde_json::json!({
                "id": "airway", "type": "line", "source": "raised",
                "layout": {"line-pitch-alignment": "map"},
                "paint": {"line-color": "#00ff00", "line-width": 10}
            })],
        )?;
        let mut map = build_map(style, 0.0).await?;
        let [w_lon, w_lat] = tile_ll(coords, 1500.0, 2048.0);
        let [e_lon, e_lat] = tile_ll(coords, 2600.0, 2048.0);
        let mz3d = encode_mz3d(
            coords,
            GeoJsonHeightMode::Absolute,
            &[[w_lon, w_lat, 120.0], [e_lon, e_lat, 120.0]],
        )?;
        upload_raw_tile_layers(&mut map, coords, &mz3d, &["airway"])?;
        let _ = render_twice(&mut map)?;

        let resolved = ResolvedFrameView::resolve(&map.context().style, map.view_state())
            .map_err(|e| format!("{e:?}"))?;
        let center = map.view_state().camera().position();
        let elev_px = resolved
            .project_world_point([center.x, center.y], 120.0)
            .ok_or("project elevated")?
            .window;
        let ground_px = resolved
            .project_world_point([center.x, center.y], 0.0)
            .ok_or("project ground")?
            .window;
        let hits = map
            .query_rendered_features(QueryGeometry::Point(elev_px), &QueryOptions::default())
            .map_err(|e| e.to_string())?;
        assert!(
            !hits.is_empty() && hits[0].layer == "airway",
            "expected airway hit at {elev_px:?}, got {hits:?}"
        );
        let ground_hits = map
            .query_rendered_features(QueryGeometry::Point(ground_px), &QueryOptions::default())
            .map_err(|e| e.to_string())?;
        assert!(
            ground_hits.is_empty(),
            "expected miss at ground footprint {ground_px:?}, got {ground_hits:?}"
        );

        let ridge = dem_image(300.0);
        map.load_dem_tiles(vec![
            (WorldTileCoords::default(), ridge.clone()),
            (coords, ridge),
        ])
        .map_err(|e| e.to_string())?;
        let _ = render_twice(&mut map)?;
        let resolved_after = ResolvedFrameView::resolve(&map.context().style, map.view_state())
            .map_err(|e| format!("{e:?}"))?;
        let elev_px_after = resolved_after
            .project_world_point([center.x, center.y], 120.0)
            .ok_or("project elevated after plateau")?
            .window;
        assert!(
            elev_px_after[1] >= 0.0 && elev_px_after[1] <= f64::from(SIZE),
            "expected reprojected elevated pixel in viewport, got {elev_px_after:?}"
        );
        let occluded = map
            .query_rendered_features(
                QueryGeometry::Point(elev_px_after),
                &QueryOptions::default(),
            )
            .map_err(|e| e.to_string())?;
        assert!(
            occluded.is_empty(),
            "300 m terrain plateau must occlude 120 m line pick at {elev_px_after:?}, got {occluded:?}"
        );
        Ok(())
    })
}
