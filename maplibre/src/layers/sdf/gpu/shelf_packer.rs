//! Shelf bin allocator with free-span coalescing and contiguous dirty-strip merging for shared
//! symbol atlas texture pages.

/// Allocated outer slot inside a shared atlas page, including a 1-texel clear border on each side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BinSlot {
    pub(crate) shelf_idx: u16,
    pub(crate) outer_x: u16,
    pub(crate) outer_y: u16,
    pub(crate) outer_w: u16,
    pub(crate) outer_h: u16,
}

impl BinSlot {
    /// Returns the top-left inner texel coordinate inside the 1-texel clear border.
    #[inline]
    pub(crate) const fn inner_origin(self) -> [u16; 2] {
        [self.outer_x + 1, self.outer_y + 1]
    }
}

/// Contiguous horizontal upload strip on a single shelf covering `bin_range_start..bin_range_end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DirtyStrip {
    pub(crate) x: u16,
    pub(crate) y: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) bin_range_start: usize,
    pub(crate) bin_range_end: usize,
}

#[derive(Clone, Copy, Debug)]
struct FreeSpan {
    x: u16,
    width: u16,
}

#[derive(Clone, Debug)]
struct Shelf {
    y: u16,
    height: u16,
    cursor_x: u16,
    free_slots: Vec<FreeSpan>,
    live_count: u32,
}

impl Shelf {
    fn try_take_free(&mut self, outer_w: u16) -> Option<u16> {
        let mut best_idx: Option<usize> = None;
        let mut best_w = u16::MAX;
        for (idx, span) in self.free_slots.iter().enumerate() {
            if span.width >= outer_w && span.width < best_w {
                best_idx = Some(idx);
                best_w = span.width;
            }
        }
        let idx = best_idx?;
        let span = self.free_slots.get_mut(idx)?;
        let x = span.x;
        if span.width > outer_w {
            span.x = span.x.saturating_add(outer_w);
            span.width = span.width.saturating_sub(outer_w);
        } else {
            self.free_slots.remove(idx);
        }
        self.live_count = self.live_count.saturating_add(1);
        Some(x)
    }

    fn can_fit(&self, outer_w: u16, page_width: u16) -> bool {
        self.free_slots.iter().any(|span| span.width >= outer_w)
            || self.cursor_x.saturating_add(outer_w) <= page_width
    }

    fn release_span(&mut self, x: u16, width: u16) {
        self.live_count = self.live_count.saturating_sub(1);
        let pos = self.free_slots.partition_point(|span| span.x < x);
        self.free_slots.insert(pos, FreeSpan { x, width });
        if pos > 0 {
            let merge_prev = match (self.free_slots.get(pos - 1), self.free_slots.get(pos)) {
                (Some(prev), Some(curr)) => prev.x.saturating_add(prev.width) == curr.x,
                _ => false,
            };
            if merge_prev {
                let curr_w = self.free_slots.remove(pos).width;
                if let Some(prev) = self.free_slots.get_mut(pos - 1) {
                    prev.width = prev.width.saturating_add(curr_w);
                }
                return self.merge_after_and_trim(pos - 1);
            }
        }
        self.merge_after_and_trim(pos);
    }

    fn merge_after_and_trim(&mut self, idx: usize) {
        loop {
            let merge_next = match (self.free_slots.get(idx), self.free_slots.get(idx + 1)) {
                (Some(curr), Some(next)) => curr.x.saturating_add(curr.width) == next.x,
                _ => false,
            };
            if !merge_next {
                break;
            }
            let next_w = self.free_slots.remove(idx + 1).width;
            if let Some(curr) = self.free_slots.get_mut(idx) {
                curr.width = curr.width.saturating_add(next_w);
            }
        }
        while self
            .free_slots
            .last()
            .is_some_and(|last| last.x.saturating_add(last.width) == self.cursor_x)
        {
            if let Some(last) = self.free_slots.pop() {
                self.cursor_x = last.x;
            }
        }
    }
}

/// Pure CPU shelf allocator managing non-overlapping [`BinSlot`]s on a fixed-size page.
#[derive(Clone, Debug)]
pub(crate) struct PageAllocator {
    width: u16,
    height: u16,
    next_y: u16,
    shelves: Vec<Shelf>,
}

impl PageAllocator {
    pub(crate) fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            next_y: 0,
            shelves: Vec::new(),
        }
    }

    pub(crate) fn allocate(&mut self, outer_w: u16, outer_h: u16) -> Option<BinSlot> {
        if outer_w == 0 || outer_h == 0 || outer_w > self.width || outer_h > self.height {
            return None;
        }
        let tight_max = outer_h
            .saturating_add(outer_h / 2)
            .max(outer_h.saturating_add(12));
        let chosen = self
            .find_best_shelf(outer_w, outer_h, Some(tight_max))
            .or_else(|| self.find_best_shelf(outer_w, outer_h, None));
        if let Some(shelf_idx) = chosen {
            let shelf = self.shelves.get_mut(shelf_idx)?;
            let x = shelf.try_take_free(outer_w).or_else(|| {
                if shelf.cursor_x.saturating_add(outer_w) <= self.width {
                    let cur = shelf.cursor_x;
                    shelf.cursor_x = cur.saturating_add(outer_w);
                    shelf.live_count = shelf.live_count.saturating_add(1);
                    Some(cur)
                } else {
                    None
                }
            })?;
            return Some(BinSlot {
                shelf_idx: u16::try_from(shelf_idx).ok()?,
                outer_x: x,
                outer_y: shelf.y,
                outer_w,
                outer_h,
            });
        }
        if self.next_y.saturating_add(outer_h) > self.height {
            return None;
        }
        let shelf_idx = u16::try_from(self.shelves.len()).ok()?;
        let y = self.next_y;
        self.next_y = self.next_y.saturating_add(outer_h);
        self.shelves.push(Shelf {
            y,
            height: outer_h,
            cursor_x: outer_w,
            free_slots: Vec::new(),
            live_count: 1,
        });
        Some(BinSlot {
            shelf_idx,
            outer_x: 0,
            outer_y: y,
            outer_w,
            outer_h,
        })
    }

    fn find_best_shelf(
        &self,
        outer_w: u16,
        outer_h: u16,
        max_height: Option<u16>,
    ) -> Option<usize> {
        let mut best: Option<(usize, u16)> = None;
        for (idx, shelf) in self.shelves.iter().enumerate() {
            if shelf.height < outer_h {
                continue;
            }
            if max_height.is_some_and(|limit| shelf.height > limit) {
                continue;
            }
            if !shelf.can_fit(outer_w, self.width) {
                continue;
            }
            let slack = shelf.height.saturating_sub(outer_h);
            if best.is_none_or(|(_, best_slack)| slack < best_slack) {
                best = Some((idx, slack));
            }
        }
        best.map(|(idx, _)| idx)
    }

    pub(crate) fn free(&mut self, slot: BinSlot) {
        if let Some(shelf) = self.shelves.get_mut(usize::from(slot.shelf_idx)) {
            shelf.release_span(slot.outer_x, slot.outer_w);
        }
        while self
            .shelves
            .last()
            .is_some_and(|shelf| shelf.live_count == 0)
        {
            if let Some(removed) = self.shelves.pop() {
                self.next_y = removed.y;
            }
        }
    }

    pub(crate) fn can_fit_all(&self, missing_outer_dims: &[(u16, u16)]) -> bool {
        if missing_outer_dims.is_empty() {
            return true;
        }
        let mut probe = self.clone();
        missing_outer_dims
            .iter()
            .all(|&(w, h)| probe.allocate(w, h).is_some())
    }
}

/// Sorts newly allocated `(slot, src_rect)` pairs by `(shelf_idx, outer_x)` and merges strictly
/// contiguous bins on the same shelf into minimal [`DirtyStrip`] upload regions.
pub(crate) fn merge_dirty_strips(bins: &mut [(BinSlot, [u16; 4])]) -> Vec<DirtyStrip> {
    if bins.is_empty() {
        return Vec::new();
    }
    bins.sort_unstable_by_key(|(slot, _)| (slot.shelf_idx, slot.outer_x));
    let mut strips = Vec::new();
    let Some((first, _)) = bins.first() else {
        return strips;
    };
    let mut cur_shelf = first.shelf_idx;
    let mut cur_x = first.outer_x;
    let mut cur_y = first.outer_y;
    let mut cur_end = first.outer_x.saturating_add(first.outer_w);
    let mut cur_h = first.outer_h;
    let mut start = 0usize;
    for (idx, (slot, _)) in bins.iter().enumerate().skip(1) {
        if slot.shelf_idx == cur_shelf && slot.outer_x == cur_end {
            cur_end = cur_end.saturating_add(slot.outer_w);
            cur_h = cur_h.max(slot.outer_h);
        } else {
            strips.push(DirtyStrip {
                x: cur_x,
                y: cur_y,
                width: cur_end.saturating_sub(cur_x),
                height: cur_h,
                bin_range_start: start,
                bin_range_end: idx,
            });
            cur_shelf = slot.shelf_idx;
            cur_x = slot.outer_x;
            cur_y = slot.outer_y;
            cur_end = slot.outer_x.saturating_add(slot.outer_w);
            cur_h = slot.outer_h;
            start = idx;
        }
    }
    strips.push(DirtyStrip {
        x: cur_x,
        y: cur_y,
        width: cur_end.saturating_sub(cur_x),
        height: cur_h,
        bin_range_start: start,
        bin_range_end: bins.len(),
    });
    strips
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_allocates_within_height_band_and_reclaims_trailing_shelves() {
        let mut alloc = PageAllocator::new(64, 64);
        let a = alloc.allocate(20, 12).expect("a");
        let b = alloc.allocate(20, 16).expect("b");
        assert_eq!(a.shelf_idx, 0);
        assert_eq!(b.shelf_idx, 1);
        let c = alloc.allocate(20, 10).expect("c fits band of shelf 0");
        assert_eq!(c.shelf_idx, 0);
        assert_eq!(c.outer_x, 20);
        assert_eq!(c.inner_origin(), [21, 1]);

        alloc.free(b);
        assert_eq!(alloc.shelves.len(), 1);
        assert_eq!(alloc.next_y, 12);

        alloc.free(a);
        alloc.free(c);
        assert!(alloc.shelves.is_empty());
        assert_eq!(alloc.next_y, 0);
    }

    #[test]
    fn free_spans_coalesce_and_trim_cursor() {
        let mut alloc = PageAllocator::new(64, 32);
        let a = alloc.allocate(16, 10).expect("a");
        let b = alloc.allocate(16, 10).expect("b");
        let c = alloc.allocate(16, 10).expect("c");
        alloc.free(a);
        alloc.free(b);
        let shelf = &alloc.shelves[0];
        assert_eq!(shelf.free_slots.len(), 1);
        assert_eq!(shelf.free_slots[0].x, 0);
        assert_eq!(shelf.free_slots[0].width, 32);
        let merged = alloc.allocate(30, 10).expect("merged");
        assert_eq!(merged.outer_x, 0);
        alloc.free(c);
        assert_eq!(alloc.shelves[0].cursor_x, 30);
    }

    #[test]
    fn can_fit_all_matches_allocate_and_merge_dirty_strips_splits_gaps() {
        let mut alloc = PageAllocator::new(64, 32);
        let live = alloc.allocate(10, 10).expect("live");
        let gap = alloc.allocate(10, 10).expect("gap");
        let right = alloc.allocate(10, 10).expect("right");
        alloc.free(gap);
        assert!(alloc.can_fit_all(&[(10, 10), (34, 10)]));
        assert!(!alloc.can_fit_all(&[(64, 24)]));

        let mut bins = vec![
            (right, [0, 0, 8, 8]),
            (live, [10, 0, 8, 8]),
            (
                BinSlot {
                    shelf_idx: 0,
                    outer_x: 30,
                    outer_y: 0,
                    outer_w: 12,
                    outer_h: 12,
                },
                [20, 0, 10, 10],
            ),
        ];
        let strips = merge_dirty_strips(&mut bins);
        assert_eq!(strips.len(), 2);
        assert_eq!(strips[0].x, 0);
        assert_eq!(strips[0].width, 10);
        assert_eq!(strips[0].bin_range_start..strips[0].bin_range_end, 0..1);
        assert_eq!(strips[1].x, 20);
        assert_eq!(strips[1].width, 22);
        assert_eq!(strips[1].height, 12);
        assert_eq!(strips[1].bin_range_start..strips[1].bin_range_end, 1..3);
    }
}
