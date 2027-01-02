//! Compact `MZ3D` container carrying a vector tile's MVT metadata layer alongside exact
//! per-vertex 3D coordinates `(x, y, z_m)` for GeoJSON `heightMode` sources.

use std::sync::Arc;

use geozero::mvt::{tile, Message};

use super::MeshHeightMode;
use crate::{
    coords::{WorldTileCoords, EXTENT},
    io::geometry_index::{FeatureMeta, IndexedGeometry, IndexedLine3d},
    style::{
        expression::FeatureProperties,
        feature_state::{sync_properties_feature_state, FeatureStateSyncContext},
        source::PromoteId,
    },
};

/// Binary magic header identifying an `MZ3D` raised-geometry vector tile payload.
pub const MAGIC: &[u8; 4] = b"MZ3D";

/// Geometry kind of a single feature's 3D parts inside [`Raised3dTile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RaisedGeomKind {
    /// Point or multi-point (2D fallback handled by MVT).
    Point = 1,
    /// Open polyline or multi-polyline.
    Line = 2,
    /// Closed polygon ring(s).
    Polygon = 3,
}

impl RaisedGeomKind {
    fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::Point),
            2 => Some(Self::Line),
            3 => Some(Self::Polygon),
            _ => None,
        }
    }
}

/// 3D part list aligned 1-to-1 with `mvt_layer.features`.
#[derive(Clone, Debug, PartialEq)]
pub struct RaisedFeature3d {
    /// Geometry kind matching the corresponding MVT feature.
    pub kind: RaisedGeomKind,
    /// Tile-local `(x, y, z_m)` parts; polygons hold closed rings.
    pub parts: Vec<Vec<[f32; 3]>>,
}

/// Decoded `MZ3D` tile payload carrying MVT properties/IDs and exact 3D vertex streams.
#[derive(Clone, Debug)]
pub struct Raised3dTile {
    /// Vertical datum of every `z_m` coordinate in this tile.
    pub height_mode: MeshHeightMode,
    /// Tile coordinate extent (normally `4096`).
    pub extent: u32,
    /// Embedded MVT layer holding feature IDs, keys, values, and tags.
    pub mvt_layer: tile::Layer,
    /// Parallel 3D parts (`features_3d.len() == mvt_layer.features.len()`).
    pub features_3d: Vec<RaisedFeature3d>,
}

/// Returns `true` when `bytes` starts with the `MZ3D` container header.
#[inline]
pub(crate) fn is_raised_3d(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// Encodes an MVT layer and its 1-to-1 3D feature parts into an `MZ3D` byte buffer.
#[cfg(feature = "geojson")]
pub(crate) fn encode_raised_3d(
    height_mode: MeshHeightMode,
    extent: u32,
    mvt_layer: tile::Layer,
    features_3d: &[RaisedFeature3d],
) -> Vec<u8> {
    let mvt_bytes = geozero::mvt::Tile {
        layers: vec![mvt_layer],
    }
    .encode_to_vec();
    let mut out = Vec::with_capacity(17 + mvt_bytes.len() + features_3d.len() * 32);
    out.extend_from_slice(MAGIC);
    out.push(height_mode.to_u8());
    out.extend_from_slice(&extent.to_le_bytes());
    out.extend_from_slice(&(mvt_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&mvt_bytes);
    out.extend_from_slice(&(features_3d.len() as u32).to_le_bytes());
    for feature in features_3d {
        out.push(feature.kind as u8);
        out.extend_from_slice(&(feature.parts.len() as u32).to_le_bytes());
        for part in &feature.parts {
            out.extend_from_slice(&(part.len() as u32).to_le_bytes());
            for &[x, y, z] in part {
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
                out.extend_from_slice(&z.to_le_bytes());
            }
        }
    }
    out
}

/// Decodes an `MZ3D` payload back into its MVT metadata layer and parallel 3D parts.
pub(crate) fn decode_raised_3d(bytes: &[u8]) -> Result<Raised3dTile, &'static str> {
    let mut cursor = Cursor::new(bytes);
    let magic = cursor.read_bytes(4)?;
    if magic != MAGIC {
        return Err("invalid MZ3D magic header");
    }
    let height_mode =
        MeshHeightMode::from_u8(cursor.read_u8()?).ok_or("invalid MZ3D height mode")?;
    let extent = cursor.read_u32()?;
    let mvt_len = cursor.read_u32()? as usize;
    let mvt_slice = cursor.read_bytes(mvt_len)?;
    let mut tile =
        geozero::mvt::Tile::decode(mvt_slice).map_err(|_| "invalid embedded MVT in MZ3D")?;
    let mvt_layer = tile
        .layers
        .pop()
        .ok_or("missing embedded MVT layer in MZ3D")?;
    let feature_count = cursor.read_u32()? as usize;
    if feature_count != mvt_layer.features.len() {
        return Err("MZ3D feature count does not match embedded MVT layer");
    }
    let mut features_3d = Vec::with_capacity(feature_count);
    for _ in 0..feature_count {
        let kind =
            RaisedGeomKind::from_u8(cursor.read_u8()?).ok_or("invalid MZ3D geometry kind")?;
        let part_count = cursor.read_u32()? as usize;
        if part_count > 1_000_000 {
            return Err("MZ3D part count exceeds sanity limit");
        }
        let mut parts = Vec::with_capacity(part_count);
        for _ in 0..part_count {
            let point_count = cursor.read_u32()? as usize;
            let byte_len = point_count
                .checked_mul(12)
                .ok_or("MZ3D vertex byte count overflow")?;
            let raw = cursor.read_bytes(byte_len)?;
            let mut pts = Vec::with_capacity(point_count);
            for chunk in raw.as_chunks::<12>().0 {
                let x = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                let y = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                let z = f32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
                pts.push([x, y, z]);
            }
            parts.push(pts);
        }
        features_3d.push(RaisedFeature3d { kind, parts });
    }
    Ok(Raised3dTile {
        height_mode,
        extent: extent.max(1),
        mvt_layer,
        features_3d,
    })
}

/// Rescales a decoded `MZ3D` tile from ancestor `from` into descendant `to`, preserving Z heights
/// and vertical climbs while clipping parts to a generous buffered tile window.
pub(crate) fn rescale_raised_3d(
    tile: &mut Raised3dTile,
    from: WorldTileCoords,
    to: WorldTileCoords,
) {
    let dz = u8::from(to.z).saturating_sub(u8::from(from.z));
    if dz == 0 {
        return;
    }
    let scale = f64::from(1_u32 << dz.min(24));
    let ox = f64::from(to.x - (from.x << dz.min(24))) * f64::from(tile.extent);
    let oy = f64::from(to.y - (from.y << dz.min(24))) * f64::from(tile.extent);
    let buf = f32::from(tile.extent as u16) * 0.25;
    let ext = tile.extent as f32;
    let bounds = [-buf, -buf, ext + buf, ext + buf];
    let mut kept_mvt = Vec::with_capacity(tile.mvt_layer.features.len());
    let mut kept_3d = Vec::with_capacity(tile.features_3d.len());
    let mvt_feats = std::mem::take(&mut tile.mvt_layer.features);
    let feats_3d = std::mem::take(&mut tile.features_3d);
    for (mvt_feat, mut feat3d) in mvt_feats.into_iter().zip(feats_3d) {
        let mut new_parts = Vec::with_capacity(feat3d.parts.len());
        for part in feat3d.parts.drain(..) {
            let scaled: Vec<[f32; 3]> = part
                .into_iter()
                .map(|[x, y, z]| {
                    [
                        (f64::from(x) * scale - ox) as f32,
                        (f64::from(y) * scale - oy) as f32,
                        z,
                    ]
                })
                .collect();
            if feat3d.kind == RaisedGeomKind::Line {
                clip_polyline_3d_into(&scaled, bounds, &mut new_parts);
            } else if scaled.iter().any(|p| {
                p[0] >= bounds[0] && p[0] <= bounds[2] && p[1] >= bounds[1] && p[1] <= bounds[3]
            }) {
                new_parts.push(scaled);
            }
        }
        if !new_parts.is_empty() || feat3d.kind == RaisedGeomKind::Point {
            feat3d.parts = new_parts;
            kept_mvt.push(mvt_feat);
            kept_3d.push(feat3d);
        }
    }
    tile.mvt_layer.features = kept_mvt;
    tile.features_3d = kept_3d;
}

/// Clips a 3D polyline to `[west, north, east, south]` with linear Z interpolation while
/// keeping consecutive vertical segments (`dx == 0, dy == 0, dz != 0`).
pub(crate) fn clip_polyline_3d_into(
    pts: &[[f32; 3]],
    bounds: [f32; 4],
    out: &mut Vec<Vec<[f32; 3]>>,
) {
    let mut current: Option<(Vec<[f32; 3]>, bool)> = None;
    for pair in pts.windows(2) {
        let [a, b] = *pair else { continue };
        let Some((t0, t1)) = clip_seg_f32([a[0], a[1]], [b[0], b[1]], bounds) else {
            flush_part(out, &mut current);
            continue;
        };
        let p0 = [
            a[0] + t0 * (b[0] - a[0]),
            a[1] + t0 * (b[1] - a[1]),
            a[2] + t0 * (b[2] - a[2]),
        ];
        let p1 = [
            a[0] + t1 * (b[0] - a[0]),
            a[1] + t1 * (b[1] - a[1]),
            a[2] + t1 * (b[2] - a[2]),
        ];
        if let Some((run, prev_unclipped)) = current.as_mut()
            && *prev_unclipped
            && t0 == 0.0
        {
            run.push(p1);
            *prev_unclipped = t1 == 1.0;
            continue;
        }
        flush_part(out, &mut current);
        current = Some((vec![p0, p1], t1 == 1.0));
    }
    flush_part(out, &mut current);
}

fn flush_part(out: &mut Vec<Vec<[f32; 3]>>, current: &mut Option<(Vec<[f32; 3]>, bool)>) {
    if let Some((run, _)) = current.take()
        && run.len() >= 2
    {
        out.push(run);
    }
}

fn clip_seg_f32(
    a: [f32; 2],
    b: [f32; 2],
    [west, north, east, south]: [f32; 4],
) -> Option<(f32, f32)> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, q) in [
        (-dx, a[0] - west),
        (dx, east - a[0]),
        (-dy, a[1] - north),
        (dy, south - a[1]),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let r = q / p;
        if p < 0.0 {
            if r > t1 {
                return None;
            }
            t0 = t0.max(r);
        } else {
            if r < t0 {
                return None;
            }
            t1 = t1.min(r);
        }
    }
    Some((t0, t1))
}

/// Materializes an `MZ3D` tile into [`IndexedGeometry`] entries holding `LineString3d` for lines.
pub(crate) fn index_raised_3d_bytes(
    bytes: &[u8],
    rescale: Option<(WorldTileCoords, WorldTileCoords)>,
    promote_id: Option<&PromoteId>,
    feature_state: Option<&Arc<crate::style::feature_state::SourceFeatureState>>,
) -> Vec<IndexedGeometry<f64>> {
    let Ok(mut tile) = decode_raised_3d(bytes) else {
        return Vec::new();
    };
    if let Some((from, to)) = rescale {
        rescale_raised_3d(&mut tile, from, to);
    }
    index_raised_3d_tile(&tile, promote_id, feature_state)
}

/// Indexes a decoded [`Raised3dTile`] into `ExactGeometry::LineString3d` entries (and 2D points
/// or polygons for non-line features).
pub(crate) fn index_raised_3d_tile(
    tile: &Raised3dTile,
    promote_id: Option<&PromoteId>,
    feature_state: Option<&Arc<crate::style::feature_state::SourceFeatureState>>,
) -> Vec<IndexedGeometry<f64>> {
    let scale = EXTENT / f64::from(tile.extent.max(1));
    let ground_relative = tile.height_mode == MeshHeightMode::Ground;
    let source_layer: Arc<str> = Arc::from(tile.mvt_layer.name.as_str());
    let state_ctx =
        (promote_id.is_some() || feature_state.is_some()).then(|| FeatureStateSyncContext {
            promote_property: promote_id
                .and_then(|p| p.property_for(Some(&tile.mvt_layer.name)))
                .map(str::to_owned),
            source_state: feature_state.cloned(),
            source_layer: Some(tile.mvt_layer.name.clone()),
        });
    let mut out = Vec::new();
    for (feat_idx, (mvt_feat, feat3d)) in tile
        .mvt_layer
        .features
        .iter()
        .zip(&tile.features_3d)
        .enumerate()
    {
        let mut props = FeatureProperties::default();
        super::fill_feature_properties(&tile.mvt_layer, mvt_feat, &mut props);
        if let Some(ctx) = &state_ctx {
            sync_properties_feature_state(
                &mut props,
                mvt_feat.id,
                ctx.promote_property.as_deref(),
                ctx.source_state.as_deref(),
                ctx.source_layer.as_deref(),
            );
        }
        let meta = FeatureMeta {
            properties: Arc::new(props),
            source_layer: Arc::clone(&source_layer),
            id: mvt_feat.id,
            feature_index: u32::try_from(feat_idx).unwrap_or(u32::MAX),
        };
        if matches!(feat3d.kind, RaisedGeomKind::Line | RaisedGeomKind::Polygon) {
            for part in &feat3d.parts {
                let coords = part
                    .iter()
                    .map(|&[x, y, _]| geo_types::Coord {
                        x: f64::from(x) * scale,
                        y: f64::from(y) * scale,
                    })
                    .collect();
                let heights: Box<[f32]> = part.iter().map(|p| p[2]).collect();
                if let Some(line) =
                    IndexedLine3d::new(geo_types::LineString::new(coords), heights, ground_relative)
                    && let Some(geom) = IndexedGeometry::from_linestring_3d(line, meta.clone())
                {
                    out.push(geom);
                }
            }
        }
    }
    out
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let end = self.pos.checked_add(len).ok_or("MZ3D offset overflow")?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or("truncated MZ3D payload")?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, &'static str> {
        Ok(*self.read_bytes(1)?.first().ok_or("truncated MZ3D u8")?)
    }

    fn read_u32(&mut self) -> Result<u32, &'static str> {
        let &[b0, b1, b2, b3] = self.read_bytes(4)? else {
            return Err("truncated MZ3D u32");
        };
        Ok(u32::from_le_bytes([b0, b1, b2, b3]))
    }
}
