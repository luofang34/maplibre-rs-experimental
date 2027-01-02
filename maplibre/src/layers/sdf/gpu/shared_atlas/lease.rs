//! Per-tile shared atlas lease state and tile-local-to-shared-page UV remapping.

/// Source inner rectangle and destination inner origin on a shared atlas page.
#[derive(Clone, Copy)]
pub(super) struct RemapRect {
    pub(super) src: [u16; 4],
    pub(super) dst_origin: [u16; 2],
}

/// Active lease mapping one tile-local [`SymbolAtlas`](crate::sdf::assets::SymbolAtlas) onto a
/// single shared atlas texture page.
pub(crate) struct TileAtlasLease {
    pub(crate) page_id: u32,
    pub(crate) page_size: [u32; 2],
    pub(super) leased_keys: Vec<[u64; 2]>,
    exact_rects: rustc_hash::FxHashMap<[u16; 4], [u16; 2]>,
    remap_entries: Vec<RemapRect>,
}

impl TileAtlasLease {
    /// Creates an empty fallback lease when no page could be acquired.
    pub(super) fn empty(page_size: [u32; 2]) -> Self {
        Self {
            page_id: 0,
            page_size,
            leased_keys: Vec::new(),
            exact_rects: rustc_hash::FxHashMap::default(),
            remap_entries: Vec::new(),
        }
    }

    /// Constructs a lease from acquired content keys and rectangle mappings.
    pub(super) fn new(
        page_id: u32,
        page_size: [u32; 2],
        leased_keys: Vec<[u64; 2]>,
        exact_rects: rustc_hash::FxHashMap<[u16; 4], [u16; 2]>,
        remap_entries: Vec<RemapRect>,
    ) -> Self {
        Self {
            page_id,
            page_size,
            leased_keys,
            exact_rects,
            remap_entries,
        }
    }

    /// Translates a tile-local texel UV rectangle `[u0, v0, u1, v1]` into shared-page texels.
    pub(crate) fn remap_uv(&self, uv: [u16; 4]) -> [u16; 4] {
        if uv[0] >= uv[2] || uv[1] >= uv[3] {
            return uv;
        }
        let w = uv[2] - uv[0];
        let h = uv[3] - uv[1];
        if let Some(&[dx, dy]) = self.exact_rects.get(&[uv[0], uv[1], w, h]) {
            return [dx, dy, dx.saturating_add(w), dy.saturating_add(h)];
        }
        if w >= 2
            && h >= 2
            && let Some(&[dx, dy]) = self.exact_rects.get(&[uv[0] + 1, uv[1] + 1, w - 2, h - 2])
        {
            let x0 = dx.saturating_sub(1);
            let y0 = dy.saturating_sub(1);
            return [x0, y0, x0.saturating_add(w), y0.saturating_add(h)];
        }
        let (u0, v0, u1, v1) = (
            u32::from(uv[0]),
            u32::from(uv[1]),
            u32::from(uv[2]),
            u32::from(uv[3]),
        );
        for entry in &self.remap_entries {
            let [sx, sy, sw, sh] = entry.src.map(u32::from);
            let fits_border =
                u0 + 1 >= sx && u1 <= sx + sw + 1 && v0 + 1 >= sy && v1 <= sy + sh + 1;
            let overlaps_inner = u0 < sx + sw && u1 > sx && v0 < sy + sh && v1 > sy;
            if fits_border && overlaps_inner {
                let dx_delta = i32::from(entry.dst_origin[0]) - sx as i32;
                let dy_delta = i32::from(entry.dst_origin[1]) - sy as i32;
                return [
                    (u0 as i32 + dx_delta).max(0) as u16,
                    (v0 as i32 + dy_delta).max(0) as u16,
                    (u1 as i32 + dx_delta).max(0) as u16,
                    (v1 as i32 + dy_delta).max(0) as u16,
                ];
            }
        }
        uv
    }

    /// Translates all quad UV rectangles in place from tile-local atlas texels to shared-page texels.
    pub(crate) fn remap_quads(&self, quads: &mut [crate::render::shaders::GpuSymbolQuad]) {
        for quad in quads {
            quad.set_uv_rect(self.remap_uv(quad.uv_rect()));
        }
    }
}
