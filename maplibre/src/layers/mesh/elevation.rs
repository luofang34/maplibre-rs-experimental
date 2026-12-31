//! Rigid-body terrain DEM elevation for `MeshHeightMode::Ground` landmark meshes.

use crate::{
    coords::{WorldTileCoords, EXTENT},
    io::vector_tile::MeshHeightMode,
    mesh::{union_bounds_3d, AvailableMeshLayerBucket, EMPTY_BOUNDS_3D},
    render::shaders::MeshVertex,
    terrain::dem_lookup::DemLookup,
};

/// Samples ground elevation in metres at tile-local `point` on `coords`, returning `0.0` when
/// terrain is absent or the DEM tile covering `point` is not yet loaded.
#[inline]
pub(crate) fn sample_tile_ground_meters(
    coords: WorldTileCoords,
    point: [f32; 2],
    lookup: Option<&DemLookup<'_>>,
) -> f32 {
    let Some(lookup) = lookup else {
        return 0.0;
    };
    let tiles = 2_f64.powi(i32::from(u8::from(coords.z)));
    let mx = (f64::from(coords.x) + f64::from(point[0]) / EXTENT) / tiles;
    let my = (f64::from(coords.y) + f64::from(point[1]) / EXTENT) / tiles;
    let sampled = lookup.finest(mx, my).unwrap_or(0.0);
    if sampled.is_finite() {
        sampled as f32
    } else {
        0.0
    }
}

/// Applies pre-sampled per-feature ground offsets into `out` without altering normals or geometry
/// proportions.
pub(crate) fn apply_ground_offsets_into(
    bucket: &AvailableMeshLayerBucket,
    offsets: Option<&[f32]>,
    out: &mut Vec<MeshVertex>,
) {
    out.clear();
    out.extend_from_slice(&bucket.buffer.vertices);
    let Some(offsets) = offsets.filter(|_| bucket.height_mode == MeshHeightMode::Ground) else {
        return;
    };
    for (idx, span) in bucket.features.iter().enumerate() {
        let ground_m = offsets.get(idx).copied().unwrap_or(0.0);
        if ground_m == 0.0 {
            continue;
        }
        let start = span.vertex_range.start as usize;
        let end = (span.vertex_range.end as usize).min(out.len());
        if let Some(slice) = out.get_mut(start..end) {
            for vertex in slice {
                *vertex = vertex.with_elevation_offset(ground_m);
            }
        }
    }
}

/// Shifts `bounds_3d` on `Ground` features, clusters, and `tile_bounds_3d` using per-feature delta
/// from `ground_offset_m` so repeated DEM updates never double-shift Z bounds.
pub(crate) fn reground_bucket_bounds(
    bucket: &mut AvailableMeshLayerBucket,
    offsets: Option<&[f32]>,
) {
    if bucket.height_mode != MeshHeightMode::Ground {
        return;
    }
    let mut changed = false;
    for (idx, span) in bucket.features.iter_mut().enumerate() {
        let new_off = offsets
            .and_then(|slice| slice.get(idx).copied())
            .unwrap_or(0.0);
        let delta = new_off - span.ground_offset_m;
        if delta != 0.0 {
            span.bounds_3d.0[2] += delta;
            span.bounds_3d.1[2] += delta;
            span.ground_offset_m = new_off;
            changed = true;
        }
    }
    if !changed {
        return;
    }
    let mut tile_bounds: Option<([f32; 3], [f32; 3])> = None;
    let mut f_cursor = 0_usize;
    for cluster in &mut bucket.clusters {
        let mut c_bounds: Option<([f32; 3], [f32; 3])> = None;
        while let Some(span) = bucket.features.get(f_cursor) {
            if span.index_range.start < cluster.index_range.start {
                f_cursor += 1;
                continue;
            }
            if span.index_range.end > cluster.index_range.end {
                break;
            }
            c_bounds =
                Some(c_bounds.map_or(span.bounds_3d, |b| union_bounds_3d(b, span.bounds_3d)));
            f_cursor += 1;
        }
        if let Some(bounds) = c_bounds {
            cluster.bounds_3d = bounds;
            tile_bounds = Some(tile_bounds.map_or(bounds, |t| union_bounds_3d(t, bounds)));
        }
    }
    if tile_bounds.is_none() {
        for span in &bucket.features {
            tile_bounds =
                Some(tile_bounds.map_or(span.bounds_3d, |t| union_bounds_3d(t, span.bounds_3d)));
        }
    }
    bucket.tile_bounds_3d = tile_bounds.unwrap_or(EMPTY_BOUNDS_3D);
}

#[cfg(test)]
/// Applies rigid-body per-feature ground offsets directly from `lookup` into `out`.
pub(crate) fn elevate_ground_vertices_into(
    bucket: &AvailableMeshLayerBucket,
    lookup: Option<&DemLookup<'_>>,
    out: &mut Vec<MeshVertex>,
) {
    let offsets: Option<Vec<f32>> = lookup.map(|lookup| {
        bucket
            .features
            .iter()
            .map(|span| sample_tile_ground_meters(bucket.coords, span.bbox_center, Some(lookup)))
            .collect()
    });
    apply_ground_offsets_into(bucket, offsets.as_deref(), out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        coords::ZoomLevel,
        mesh::{MeshCluster, MeshFeatureSpan},
        render::resource::OverAlignedVertexBuffer,
        style::{
            source::{DemEncoding, RasterDemSource, Source},
            terrain::TerrainSpecification,
            Style,
        },
        tcs::tiles::Tiles,
        terrain::{source::dem_source, DemTile, DemTileComponent, LoadedDem},
    };

    fn flat_dem(elevation_m: f32, unpack: [f64; 4]) -> Option<DemTile> {
        let encoded = (elevation_m + 32768.0).clamp(0.0, 65535.99);
        let r = (encoded / 256.0).floor() as u8;
        let rem = encoded - f32::from(r) * 256.0;
        let g = rem.floor() as u8;
        let b = ((rem - f32::from(g)) * 256.0).round().clamp(0.0, 255.0) as u8;
        let dim = 4_u32;
        let stride = dim + 4;
        let mut rgba = Vec::with_capacity((stride * stride * 4) as usize);
        for _ in 0..(stride * stride) {
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        DemTile::from_raw_parts(
            dim,
            stride,
            rgba,
            unpack,
            f64::from(elevation_m),
            f64::from(elevation_m),
        )
        .ok()
    }

    #[test]
    fn ground_mode_shifts_entire_feature_rigidly_including_negative_foundation(
    ) -> Result<(), &'static str> {
        let mut style = Style::default();
        style.sources.insert(
            "dem".to_owned(),
            Source::RasterDem(RasterDemSource {
                tiles: Some(vec!["https://example.com/{z}/{x}/{y}.png".to_owned()]),
                tile_size: Some(256),
                encoding: Some(DemEncoding::Terrarium),
                minzoom: Some(0),
                maxzoom: Some(14),
                ..Default::default()
            }),
        );
        style.terrain = Some(TerrainSpecification {
            source: "dem".to_owned(),
            exaggeration: 1.0,
        });
        let dem_src = dem_source(&style).ok_or("missing dem source")?;
        let coords = WorldTileCoords {
            x: 0,
            y: 0,
            z: ZoomLevel::new(0),
        };
        let mut tiles = Tiles::default();
        let dem = flat_dem(120.0, dem_src.unpack).ok_or("failed to create flat dem")?;
        tiles
            .spawn_mut(coords)
            .ok_or("failed to spawn test tile")?
            .insert(DemTileComponent::Loaded(LoadedDem::new(dem)));
        let lookup = DemLookup::build(&tiles, &dem_src);

        let v0 = MeshVertex::new([1024.0, 1024.0], -5.0, [0.0, 0.0, 1.0]);
        let v1 = MeshVertex::new([2048.0, 1024.0], 25.0, [0.0, 0.0, 1.0]);
        let v2 = MeshVertex::new([1536.0, 2048.0], 0.0, [0.0, 0.0, 1.0]);
        let bounds = ([1024.0, 1024.0, -5.0], [2048.0, 2048.0, 25.0]);
        let mut bucket = AvailableMeshLayerBucket {
            coords,
            source_layer: "landmarks".to_owned(),
            style_layer_id: "landmarks-3d".to_owned(),
            height_mode: MeshHeightMode::Ground,
            buffer: OverAlignedVertexBuffer::from_vecs(vec![v0, v1, v2], vec![0, 1, 2], 3),
            vertex_colors: vec![],
            features: vec![MeshFeatureSpan {
                bbox_center: [1536.0, 1536.0],
                bounds_3d: bounds,
                ground_offset_m: 0.0,
                vertex_range: 0..3,
                index_range: 0..3,
            }],
            clusters: vec![MeshCluster {
                bounds_3d: bounds,
                index_range: 0..3,
            }],
            tile_bounds_3d: bounds,
            cpu_released: false,
        };

        let mut elevated = Vec::new();
        elevate_ground_vertices_into(&bucket, Some(&lookup), &mut elevated);
        assert!((elevated.first().map_or(0.0, |v| v.elevation) - 115.0).abs() < 0.25);
        assert!((elevated.get(1).map_or(0.0, |v| v.elevation) - 145.0).abs() < 0.25);
        assert!((elevated.get(2).map_or(0.0, |v| v.elevation) - 120.0).abs() < 0.25);
        assert_eq!(elevated.first().map(|v| v.normal_oct), Some(v0.normal_oct));

        reground_bucket_bounds(&mut bucket, Some(&[50.0]));
        assert_eq!(bucket.tile_bounds_3d.0[2], 45.0);
        assert_eq!(bucket.tile_bounds_3d.1[2], 75.0);
        reground_bucket_bounds(&mut bucket, Some(&[120.0]));
        assert_eq!(bucket.tile_bounds_3d.0[2], 115.0);
        assert_eq!(bucket.tile_bounds_3d.1[2], 145.0);
        assert_eq!(
            bucket.clusters.first().map(|c| c.bounds_3d),
            Some(bucket.tile_bounds_3d)
        );
        reground_bucket_bounds(&mut bucket, None);
        assert_eq!(bucket.tile_bounds_3d.0[2], -5.0);
        assert_eq!(bucket.tile_bounds_3d.1[2], 25.0);
        Ok(())
    }
}
