//! Atomic HLOD parent-to-children switchover, 3D AABB frustum culling, and cluster range coalescing.

use std::ops::Range;

use cgmath::Vector3;
use rustc_hash::FxHashSet;

use crate::{
    coords::{WorldTileCoords, EXTENT, TILE_SIZE},
    mesh::{AvailableMeshLayerBucket, MeshLayerBucketComponent, EMPTY_BOUNDS_3D},
    projection::globe::{
        covering::{aabb_compact_volume, cap::Intersection},
        covering_tiles::frustum::GlobeFrustum,
    },
    render::view_state::ViewState,
    style::Style,
    tcs::tiles::Tiles,
};

const MAX_HLOD_SEARCH_DEPTH: u8 = 4;

/// Flat-Mercator world-space frustum used for tile and cluster 3D AABB culling.
pub(super) struct MeshFrustum {
    frustum: GlobeFrustum,
    world_size: f64,
}

impl MeshFrustum {
    /// Extracts a frustum for flat Mercator views; returns `None` on globe or degenerate views.
    pub(super) fn from_view(view_state: &ViewState, style: &Style) -> Option<Self> {
        if style.uses_globe_at(view_state.style_zoom().value()) {
            return None;
        }
        let corners = view_state.frustum_corners().ok()?;
        let world_size = TILE_SIZE * 2_f64.powf(view_state.zoom().value());
        if !world_size.is_finite() || world_size <= 0.0 {
            return None;
        }
        Some(Self {
            frustum: GlobeFrustum::from_points_oriented(corners),
            world_size,
        })
    }

    #[cfg(test)]
    pub(super) fn from_points(points: [Vector3<f64>; 8], world_size: f64) -> Self {
        Self {
            frustum: GlobeFrustum::from_points_oriented(points),
            world_size,
        }
    }

    /// Tests a tile-local 3D AABB `(min, max)` shifted by `translate_tile` against the frustum.
    pub(super) fn intersects_tile_aabb(
        &self,
        coords: WorldTileCoords,
        wrap: i32,
        bounds: ([f32; 3], [f32; 3]),
        translate_tile: [f32; 2],
    ) -> bool {
        let count = 2_f64.powi(i32::from(u8::from(coords.z)));
        let size = self.world_size / count;
        let ox = (f64::from(coords.x) + f64::from(wrap) * count) * size;
        let oy = f64::from(coords.y) * size;
        let min = Vector3::new(
            ox + f64::from(bounds.0[0] + translate_tile[0]) / EXTENT * size,
            oy + f64::from(bounds.0[1] + translate_tile[1]) / EXTENT * size,
            f64::from(bounds.0[2]),
        );
        let max = Vector3::new(
            ox + f64::from(bounds.1[0] + translate_tile[0]) / EXTENT * size,
            oy + f64::from(bounds.1[1] + translate_tile[1]) / EXTENT * size,
            f64::from(bounds.1[2]),
        );
        let valid = min.x.is_finite()
            && min.y.is_finite()
            && min.z.is_finite()
            && max.x.is_finite()
            && max.y.is_finite()
            && max.z.is_finite()
            && min.x <= max.x
            && min.y <= max.y
            && min.z <= max.z;
        if !valid {
            return true;
        }
        let vol = aabb_compact_volume(min, max);
        self.frustum
            .intersects_volume(vol.points_slice(), &vol.planes)
            != Intersection::None
    }
}

/// Checks whether `coords` is GPU-resident in the mesh pool or confirmed empty for `layer_id`.
#[inline]
pub(super) fn is_mesh_tile_ready(
    tiles: &Tiles,
    pool_index: &crate::render::resource::buffer_pool::RingIndex,
    coords: WorldTileCoords,
    layer_id: &str,
) -> bool {
    let gpu_ready = pool_index
        .get_layers(coords)
        .is_some_and(|entries| entries.iter().any(|entry| entry.style_layer.id == layer_id));
    if gpu_ready {
        return true;
    }
    tiles
        .query::<&MeshLayerBucketComponent>(coords)
        .is_some_and(|comp| comp.known_empty_layers.contains(layer_id))
}

#[inline]
fn is_descendant(desc: WorldTileCoords, anc: WorldTileCoords) -> bool {
    let dz = u8::from(desc.z);
    let az = u8::from(anc.z);
    if dz <= az {
        return false;
    }
    let shift = u32::from(dz - az);
    (desc.x >> shift) == anc.x && (desc.y >> shift) == anc.y
}

#[inline]
fn is_same_or_descendant(coords: WorldTileCoords, anc: WorldTileCoords) -> bool {
    coords == anc || is_descendant(coords, anc)
}

fn subtree_ready(
    node: WorldTileCoords,
    targets: &[WorldTileCoords],
    depth: u8,
    is_ready: &impl Fn(WorldTileCoords) -> bool,
) -> bool {
    if is_ready(node) {
        return true;
    }
    if depth == 0 {
        return false;
    }
    let has_deeper = targets.iter().any(|&t| is_descendant(t, node));
    if !has_deeper {
        return false;
    }
    let next_z = crate::coords::ZoomLevel::new(u8::from(node.z).saturating_add(1));
    for q in 0..4_i32 {
        let child = WorldTileCoords {
            x: (node.x << 1) + (q & 1),
            y: (node.y << 1) + (q >> 1),
            z: next_z,
        };
        if targets.iter().any(|&t| is_same_or_descendant(t, child))
            && !subtree_ready(child, targets, depth - 1, is_ready)
        {
            return false;
        }
    }
    true
}

fn children_cover_targets(
    parent: WorldTileCoords,
    targets: &[WorldTileCoords],
    is_ready: &impl Fn(WorldTileCoords) -> bool,
) -> bool {
    let has_deeper = targets.iter().any(|&t| is_descendant(t, parent));
    if !has_deeper {
        return false;
    }
    let next_z = crate::coords::ZoomLevel::new(u8::from(parent.z).saturating_add(1));
    for q in 0..4_i32 {
        let child = WorldTileCoords {
            x: (parent.x << 1) + (q & 1),
            y: (parent.y << 1) + (q >> 1),
            z: next_z,
        };
        if targets.iter().any(|&t| is_same_or_descendant(t, child))
            && !subtree_ready(child, targets, MAX_HLOD_SEARCH_DEPTH - 1, is_ready)
        {
            return false;
        }
    }
    true
}

/// Reusable scratch buffers for atomic HLOD cut evaluation.
#[derive(Default)]
pub(super) struct HlodScratch {
    pub(super) candidates: Vec<WorldTileCoords>,
    pub(super) layer_targets: Vec<WorldTileCoords>,
    pub(super) suppressed: FxHashSet<WorldTileCoords>,
    pub(super) retired: FxHashSet<WorldTileCoords>,
}

impl HlodScratch {
    pub(super) fn clear(&mut self) {
        self.candidates.clear();
        self.layer_targets.clear();
        self.suppressed.clear();
        self.retired.clear();
    }
}

/// Computes the atomic HLOD antichain for one `(wrap, style_layer)`:
/// - `retired`: GPU-resident parents whose required in-view children are all GPU-ready/empty.
/// - `suppressed`: partial children suppressed because a GPU-resident ancestor is still kept.
pub(super) fn evaluate_atomic_hlod(
    active_coords: &[WorldTileCoords],
    targets: &[WorldTileCoords],
    is_ready: impl Fn(WorldTileCoords) -> bool,
    scratch: &mut HlodScratch,
) {
    scratch.clear();
    scratch.candidates.extend_from_slice(active_coords);
    scratch
        .candidates
        .sort_unstable_by_key(|c| (u8::from(c.z), c.y, c.x));
    for idx in 0..scratch.candidates.len() {
        let Some(&parent) = scratch.candidates.get(idx) else {
            continue;
        };
        if scratch.suppressed.contains(&parent) {
            continue;
        }
        let has_deeper_target = targets.iter().any(|&t| is_descendant(t, parent));
        let has_deeper_active = scratch.candidates.iter().any(|&d| is_descendant(d, parent));
        if !has_deeper_target && !has_deeper_active {
            continue;
        }
        if children_cover_targets(parent, targets, &is_ready) {
            scratch.retired.insert(parent);
        } else {
            for &cand in &scratch.candidates {
                if is_descendant(cand, parent) {
                    scratch.suppressed.insert(cand);
                }
            }
        }
    }
}

/// Tests `tile_bounds_3d` and per-cluster 3D AABBs against `frustum`, coalescing adjacent visible
/// cluster ranges into `out`. Returns `false` when the entire bucket is culled.
///
/// An empty `out` paired with `true` means draw the full bucket without range splitting.
pub(super) fn visible_cluster_runs(
    bucket: &AvailableMeshLayerBucket,
    coords: WorldTileCoords,
    wrap: i32,
    translate_tile: [f32; 2],
    frustum: Option<&MeshFrustum>,
    out: &mut Vec<Range<u32>>,
) -> bool {
    out.clear();
    let Some(frustum) = frustum else {
        return true;
    };
    if bucket.clusters.is_empty() && bucket.tile_bounds_3d == EMPTY_BOUNDS_3D {
        return true;
    }
    if !frustum.intersects_tile_aabb(coords, wrap, bucket.tile_bounds_3d, translate_tile) {
        return false;
    }
    if bucket.clusters.is_empty() {
        return true;
    }
    for cluster in &bucket.clusters {
        if cluster.index_range.is_empty() {
            continue;
        }
        if !frustum.intersects_tile_aabb(coords, wrap, cluster.bounds_3d, translate_tile) {
            continue;
        }
        match out.last_mut() {
            Some(prev) if prev.end == cluster.index_range.start => {
                prev.end = cluster.index_range.end;
            }
            _ => out.push(cluster.index_range.clone()),
        }
    }
    if out.is_empty() {
        return false;
    }
    if out.len() == 1
        && out
            .first()
            .is_some_and(|r| r.start == 0 && r.end == bucket.buffer.usable_indices)
    {
        out.clear();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        coords::ZoomLevel, io::vector_tile::MeshHeightMode, mesh::MeshCluster,
        render::resource::OverAlignedVertexBuffer,
    };

    fn tc(x: i32, y: i32, z: u8) -> WorldTileCoords {
        WorldTileCoords {
            x,
            y,
            z: ZoomLevel::new(z),
        }
    }

    fn unit_box_frustum(min: [f64; 3], max: [f64; 3], world_size: f64) -> MeshFrustum {
        let pts = [
            Vector3::new(min[0], max[1], max[2]),
            Vector3::new(max[0], max[1], max[2]),
            Vector3::new(max[0], min[1], max[2]),
            Vector3::new(min[0], min[1], max[2]),
            Vector3::new(min[0], max[1], min[2]),
            Vector3::new(max[0], max[1], min[2]),
            Vector3::new(max[0], min[1], min[2]),
            Vector3::new(min[0], min[1], min[2]),
        ];
        MeshFrustum::from_points(pts, world_size)
    }

    #[test]
    fn hlod_keeps_parent_until_all_four_children_ready_or_empty() {
        let p = tc(0, 0, 14);
        let c0 = tc(0, 0, 15);
        let c1 = tc(1, 0, 15);
        let c2 = tc(0, 1, 15);
        let c3 = tc(1, 1, 15);
        let targets = [c0, c1, c2, c3];
        let mut scratch = HlodScratch::default();

        // Only 2 children GPU-ready; c2 missing, c3 confirmed empty -> keep parent, suppress c0/c1.
        let active_partial = [p, c0, c1];
        let ready_partial = FxHashSet::from_iter([p, c0, c1, c3]);
        evaluate_atomic_hlod(
            &active_partial,
            &targets,
            |c| ready_partial.contains(&c),
            &mut scratch,
        );
        assert!(scratch.retired.is_empty());
        assert!(scratch.suppressed.contains(&c0));
        assert!(scratch.suppressed.contains(&c1));

        // All 4 ready (c0/c1/c2 GPU-resident, c3 confirmed empty) -> retire parent atomically.
        let active_full = [p, c0, c1, c2];
        let ready_full = FxHashSet::from_iter([p, c0, c1, c2, c3]);
        evaluate_atomic_hlod(
            &active_full,
            &targets,
            |c| ready_full.contains(&c),
            &mut scratch,
        );
        assert!(scratch.retired.contains(&p));
        assert!(scratch.suppressed.is_empty());
    }

    #[test]
    fn hlod_handles_sparse_multi_level_pyramid_and_absent_parent() {
        let z12 = tc(0, 0, 12);
        let z14_a = tc(0, 0, 14);
        let z14_b = tc(1, 0, 14);
        let targets = [z14_a, z14_b];
        let mut scratch = HlodScratch::default();

        // z13 absent, only one of two in-view z14 tiles ready -> keep z12.
        let ready_half = FxHashSet::from_iter([z12, z14_a]);
        evaluate_atomic_hlod(
            &[z12, z14_a],
            &targets,
            |c| ready_half.contains(&c),
            &mut scratch,
        );
        assert!(scratch.retired.is_empty());
        assert!(scratch.suppressed.contains(&z14_a));

        // Both in-view z14 tiles ready (even with z13 absent) -> retire z12.
        let ready_all = FxHashSet::from_iter([z12, z14_a, z14_b]);
        evaluate_atomic_hlod(
            &[z12, z14_a, z14_b],
            &targets,
            |c| ready_all.contains(&c),
            &mut scratch,
        );
        assert!(scratch.retired.contains(&z12));
        assert!(scratch.suppressed.is_empty());

        // Absent parent never suppresses ready children.
        evaluate_atomic_hlod(&[z14_a], &targets, |c| c == z14_a, &mut scratch);
        assert!(scratch.retired.is_empty());
        assert!(scratch.suppressed.is_empty());
    }

    #[test]
    fn cluster_culling_culls_off_frustum_and_coalesces_adjacent_visible_runs() {
        let coords = tc(0, 0, 0);
        let bucket = AvailableMeshLayerBucket {
            coords,
            source_layer: "city".to_owned(),
            style_layer_id: "city-3d".to_owned(),
            height_mode: MeshHeightMode::Absolute,
            buffer: OverAlignedVertexBuffer::from_vecs(vec![], vec![0; 18], 18),
            vertex_colors: vec![],
            features: vec![],
            clusters: vec![
                MeshCluster {
                    bounds_3d: ([100.0, 100.0, 0.0], [200.0, 200.0, 50.0]),
                    index_range: 0..6,
                },
                MeshCluster {
                    bounds_3d: ([300.0, 100.0, 0.0], [400.0, 200.0, 50.0]),
                    index_range: 6..12,
                },
                MeshCluster {
                    bounds_3d: ([3000.0, 3000.0, 0.0], [3200.0, 3200.0, 50.0]),
                    index_range: 12..18,
                },
            ],
            tile_bounds_3d: ([100.0, 100.0, 0.0], [3200.0, 3200.0, 50.0]),
            cpu_released: false,
        };
        let frustum = unit_box_frustum([0.0, 0.0, -10.0], [512.0, 512.0, 100.0], 4096.0);
        let mut runs = Vec::new();
        assert!(visible_cluster_runs(
            &bucket,
            coords,
            0,
            [0.0, 0.0],
            Some(&frustum),
            &mut runs,
        ));
        assert_eq!(runs, vec![0..12]);

        let far = unit_box_frustum([3500.0, 3500.0, -10.0], [3900.0, 3900.0, 100.0], 4096.0);
        assert!(!visible_cluster_runs(
            &bucket,
            coords,
            0,
            [0.0, 0.0],
            Some(&far),
            &mut runs,
        ));
    }
}
