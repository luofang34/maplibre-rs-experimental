//! Computes 16x16 (`256`-bit) partial-tile fallback clip bitmasks for overlapping vector tiles.

use smallvec::SmallVec;

use super::cover::ancestor_at;
use crate::{
    coords::WorldTileCoords,
    render::{shaders::TILE_MASK_FULL, tile_view_pattern::ViewTile},
};

const MAX_BITMASK_DEPTH: u8 = 4;

/// Populates every emitted vector shape's 16x16 fallback bitmask in `view_tiles`.
///
/// Returns `true` when all vector shapes can be clipped directly in shaders without stencil masks
/// (no `within_tile` override and no overlapping descendant deeper than `4` levels).
pub(super) fn populate_vector_tile_masks(
    view_tiles: &mut [ViewTile],
    vector_zoom_bounds: (u8, u8),
) -> bool {
    if vector_zoom_bounds.0 >= vector_zoom_bounds.1 {
        let mut any_within = false;
        for view_tile in view_tiles {
            view_tile.vector.for_each_mut(&mut |shape| {
                if shape.within_tile().is_some() {
                    any_within = true;
                }
                shape.set_tile_mask(TILE_MASK_FULL, TILE_MASK_FULL);
            });
        }
        return !any_within;
    }

    let mut drawn: SmallVec<[(i32, WorldTileCoords); 64]> = SmallVec::new();
    let mut any_within = false;
    for view_tile in view_tiles.iter() {
        view_tile.vector.for_each(&mut |shape| {
            if shape.within_tile().is_some() {
                any_within = true;
            }
            drawn.push((shape.wrap, shape.coords()));
        });
    }

    let mut has_deep_fallback = false;
    for view_tile in view_tiles {
        view_tile.vector.for_each_mut(&mut |shape| {
            let (mask_0, mask_1, deep) = compute_shape_mask(shape.wrap, shape.coords(), &drawn);
            has_deep_fallback |= deep;
            shape.set_tile_mask(mask_0, mask_1);
        });
    }
    !any_within && !has_deep_fallback
}

fn compute_shape_mask(
    wrap: i32,
    coords: WorldTileCoords,
    drawn: &[(i32, WorldTileCoords)],
) -> ([u32; 4], [u32; 4], bool) {
    let z_s = u8::from(coords.z);
    let mut words = [u32::MAX; 8];
    let mut has_deep_fallback = false;
    for &(w_c, coords_c) in drawn {
        if w_c != wrap {
            continue;
        }
        let z_c = u8::from(coords_c.z);
        if z_c <= z_s || ancestor_at(coords_c, coords.z) != Some(coords) {
            continue;
        }
        let dz = z_c - z_s;
        if dz > MAX_BITMASK_DEPTH {
            has_deep_fallback = true;
            continue;
        }
        carve_descendant(&mut words, coords, coords_c, dz);
    }
    let [w0, w1, w2, w3, w4, w5, w6, w7] = words;
    ([w0, w1, w2, w3], [w4, w5, w6, w7], has_deep_fallback)
}

fn carve_descendant(words: &mut [u32; 8], parent: WorldTileCoords, child: WorldTileCoords, dz: u8) {
    let step = 16_u32 >> dz;
    let Ok(rx) = u32::try_from(child.x - (parent.x << dz)) else {
        return;
    };
    let Ok(ry) = u32::try_from(child.y - (parent.y << dz)) else {
        return;
    };
    let limit = 1_u32 << dz;
    if rx >= limit || ry >= limit {
        return;
    }
    let row_bits = ((1_u32 << step) - 1) << (rx * step);
    for cy in (ry * step)..((ry + 1) * step) {
        let word_idx = (cy >> 1) as usize;
        let shift = (cy & 1) << 4;
        if let Some(word) = words.get_mut(word_idx) {
            *word &= !(row_bits << shift);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        coords::{Zoom, ZoomLevel},
        render::tile_view_pattern::{SourceShapes, TileShape},
    };

    fn tile(x: i32, y: i32, z: u8) -> WorldTileCoords {
        WorldTileCoords::from((x, y, ZoomLevel::new(z)))
    }

    fn view_tile(target: WorldTileCoords, vector: SourceShapes) -> ViewTile {
        ViewTile {
            target,
            vector,
            raster: Vec::new(),
        }
    }

    fn shape(coords: WorldTileCoords, wrap: i32) -> TileShape {
        let mut s = TileShape::new(coords, Zoom::new(f64::from(u8::from(coords.z))));
        s.wrap = wrap;
        s
    }

    fn mask_accepts(mask: ([u32; 4], [u32; 4]), tile_x: f32, tile_y: f32) -> bool {
        let cx = ((tile_x * (1.0 / 256.0)) as u32).min(15);
        let cy = ((tile_y * (1.0 / 256.0)) as u32).min(15);
        let w = cy >> 1;
        let v = if (w & 4) != 0 { mask.1 } else { mask.0 };
        let pair = if (w & 2) != 0 {
            (v[2], v[3])
        } else {
            (v[0], v[1])
        };
        let word = if (w & 1) != 0 { pair.1 } else { pair.0 };
        (word & (1_u32 << (((cy & 1) << 4) | cx))) != 0
    }

    fn cell_covered_by(parent: WorldTileCoords, child: WorldTileCoords, cx: u32, cy: u32) -> bool {
        let dz = u8::from(child.z).saturating_sub(u8::from(parent.z));
        if dz == 0 || ancestor_at(child, parent.z) != Some(parent) {
            return false;
        }
        let step = 16_u32 >> dz;
        let rx = (child.x - (parent.x << dz)) as u32;
        let ry = (child.y - (parent.y << dz)) as u32;
        cx >= rx * step && cx < (rx + 1) * step && cy >= ry * step && cy < (ry + 1) * step
    }

    #[test]
    fn same_zoom_fast_path_sets_full_masks_and_allows_unmasked() {
        let mut tiles = vec![
            view_tile(
                tile(0, 0, 2),
                SourceShapes::SourceEqTarget(shape(tile(0, 0, 2), 0)),
            ),
            view_tile(
                tile(1, 0, 2),
                SourceShapes::SourceEqTarget(shape(tile(1, 0, 2), 0)),
            ),
        ];
        assert!(populate_vector_tile_masks(&mut tiles, (2, 2)));
        for vt in &tiles {
            vt.vector.for_each(&mut |s| {
                assert_eq!(s.tile_mask(), (TILE_MASK_FULL, TILE_MASK_FULL));
            });
        }
    }

    #[test]
    fn single_child_carves_exact_8x8_quadrant() {
        let parent = tile(0, 0, 0);
        let child = tile(1, 1, 1);
        let mut tiles = vec![
            view_tile(tile(0, 0, 1), SourceShapes::Parent(shape(parent, 0))),
            view_tile(child, SourceShapes::SourceEqTarget(shape(child, 0))),
        ];
        assert!(populate_vector_tile_masks(&mut tiles, (0, 1)));
        let mut parent_mask = (TILE_MASK_FULL, TILE_MASK_FULL);
        tiles[0]
            .vector
            .for_each(&mut |s| parent_mask = s.tile_mask());
        for cy in 0..16 {
            for cx in 0..16 {
                let expected = !(cx >= 8 && cy >= 8);
                assert_eq!(
                    mask_accepts(
                        parent_mask,
                        cx as f32 * 256.0 + 128.0,
                        cy as f32 * 256.0 + 128.0
                    ),
                    expected,
                    "cell ({cx}, {cy})"
                );
            }
        }
    }

    #[test]
    fn mixed_depth_children_up_to_dz4_carve_exact_256_cells() {
        let parent = tile(0, 0, 14);
        let children = [
            tile(1, 0, 15),
            tile(0, 2, 16),
            tile(3, 5, 17),
            tile(5, 11, 18),
        ];
        let mut tiles = vec![view_tile(
            tile(0, 0, 15),
            SourceShapes::Parent(shape(parent, 0)),
        )];
        for child in children {
            tiles.push(view_tile(
                child,
                SourceShapes::SourceEqTarget(shape(child, 0)),
            ));
        }
        assert!(populate_vector_tile_masks(&mut tiles, (14, 18)));
        let mut parent_mask = (TILE_MASK_FULL, TILE_MASK_FULL);
        tiles[0]
            .vector
            .for_each(&mut |s| parent_mask = s.tile_mask());
        for cy in 0..16 {
            for cx in 0..16 {
                let covered = children
                    .iter()
                    .any(|&child| cell_covered_by(parent, child, cx, cy));
                assert_eq!(
                    mask_accepts(
                        parent_mask,
                        cx as f32 * 256.0 + 128.0,
                        cy as f32 * 256.0 + 128.0
                    ),
                    !covered,
                    "cell ({cx}, {cy})"
                );
            }
        }
    }

    #[test]
    fn grandparent_parent_and_child_partition_without_overlap_or_gaps() {
        let gp = tile(0, 0, 12);
        let p = tile(1, 0, 13);
        let c = tile(2, 1, 14);
        let mut tiles = vec![
            view_tile(tile(0, 0, 13), SourceShapes::Parent(shape(gp, 0))),
            view_tile(tile(3, 0, 14), SourceShapes::Parent(shape(p, 0))),
            view_tile(c, SourceShapes::SourceEqTarget(shape(c, 0))),
        ];
        assert!(populate_vector_tile_masks(&mut tiles, (12, 14)));
        let mut gp_mask = (TILE_MASK_FULL, TILE_MASK_FULL);
        let mut p_mask = (TILE_MASK_FULL, TILE_MASK_FULL);
        let mut c_mask = (TILE_MASK_FULL, TILE_MASK_FULL);
        tiles[0].vector.for_each(&mut |s| gp_mask = s.tile_mask());
        tiles[1].vector.for_each(&mut |s| p_mask = s.tile_mask());
        tiles[2].vector.for_each(&mut |s| c_mask = s.tile_mask());
        for gy in 0..16 {
            for gx in 0..16 {
                let px = gx as f32 * 256.0 + 128.0;
                let py = gy as f32 * 256.0 + 128.0;
                let mut hits = u8::from(mask_accepts(gp_mask, px, py));
                if gx >= 8 && gy < 8 {
                    hits += u8::from(mask_accepts(
                        p_mask,
                        (gx - 8) as f32 * 512.0 + 256.0,
                        py * 2.0,
                    ));
                }
                if (8..12).contains(&gx) && (4..8).contains(&gy) {
                    hits += u8::from(mask_accepts(
                        c_mask,
                        (gx - 8) as f32 * 1024.0 + 512.0,
                        (gy - 4) as f32 * 1024.0 + 512.0,
                    ));
                }
                assert_eq!(hits, 1, "grandparent cell ({gx}, {gy})");
            }
        }
    }

    #[test]
    fn deep_child_beyond_dz4_disables_bitmask_fast_path() {
        let parent = tile(0, 0, 10);
        let deep = tile(3, 7, 15);
        let mut tiles = vec![
            view_tile(tile(0, 0, 11), SourceShapes::Parent(shape(parent, 0))),
            view_tile(deep, SourceShapes::SourceEqTarget(shape(deep, 0))),
        ];
        assert!(!populate_vector_tile_masks(&mut tiles, (10, 15)));
    }

    #[test]
    fn separate_world_wraps_never_carve_each_other() {
        let parent = tile(0, 0, 0);
        let child = tile(1, 1, 1);
        let mut tiles = vec![
            view_tile(tile(0, 0, 1), SourceShapes::Parent(shape(parent, 0))),
            view_tile(child, SourceShapes::SourceEqTarget(shape(child, 1))),
        ];
        assert!(populate_vector_tile_masks(&mut tiles, (0, 1)));
        tiles[0].vector.for_each(&mut |s| {
            assert_eq!(s.tile_mask(), (TILE_MASK_FULL, TILE_MASK_FULL));
        });
    }
}
