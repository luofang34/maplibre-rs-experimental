//! Viewport-prioritized per-frame admission budget for APC worker replies.

use std::{collections::VecDeque, time::Duration};

use rustc_hash::FxHashSet;

use crate::coords::WorldTileCoords;

/// Maximum distinct tile attempts admitted per frame during steady-state `wasm32` ingestion.
#[cfg(target_arch = "wasm32")]
pub const DEFAULT_MAX_ATTEMPTS_PER_FRAME: usize = 2;
/// Maximum distinct tile attempts admitted per frame during steady-state native ingestion: half
/// of those in flight, so a burst of arrivals is spread over frames.
#[cfg(not(target_arch = "wasm32"))]
pub const DEFAULT_MAX_ATTEMPTS_PER_FRAME: usize =
    crate::io::tile_backpressure::MAX_TILES_IN_FLIGHT / 2;

/// Maximum approximate payload bytes admitted per frame during steady-state `wasm32` ingestion.
#[cfg(target_arch = "wasm32")]
pub const DEFAULT_MAX_BYTES_PER_FRAME: usize = 512 * 1024;
/// Maximum payload bytes admitted per frame during steady-state native ingestion, which is what
/// one frame uploads.
#[cfg(not(target_arch = "wasm32"))]
pub const DEFAULT_MAX_BYTES_PER_FRAME: usize = crate::tcs::memory_budget::FRAME_UPLOAD_BYTES;

/// Maximum CPU microseconds spent draining replies per frame on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub const DEFAULT_MAX_CPU_MICROS_PER_FRAME: u64 = 1_500;
/// Maximum CPU microseconds spent draining replies per frame on native hosts.
#[cfg(not(target_arch = "wasm32"))]
pub const DEFAULT_MAX_CPU_MICROS_PER_FRAME: u64 = 2_000;

/// What a message counts for when its sender did not note its size.
pub(super) const DEFAULT_MESSAGE_BYTES_ESTIMATE: usize = 64 * 1024;

/// Consecutive viewport-only budgeted frames before one off-viewport attempt is admitted.
const MAX_VIEWPORT_ONLY_STREAK: u32 = 4;

/// Tracks per-frame reply ingestion limits and active viewport tile priorities.
///
/// At least one reply is always admitted per frame so progress never stalls even when a single
/// tile exceeds the byte or CPU ceiling.
pub struct ReplyIngestionBudget {
    max_attempts: usize,
    max_bytes: usize,
    max_cpu_micros: u64,
    viewport_priority: FxHashSet<WorldTileCoords>,
    last_viewport_generation: Option<u64>,
    admitted_attempts: FxHashSet<u64>,
    admitted_replies: usize,
    admitted_bytes: usize,
    started: Option<instant::Instant>,
    consecutive_viewport_only_frames: u32,
}

impl Default for ReplyIngestionBudget {
    fn default() -> Self {
        Self::new(
            DEFAULT_MAX_ATTEMPTS_PER_FRAME,
            DEFAULT_MAX_BYTES_PER_FRAME,
            DEFAULT_MAX_CPU_MICROS_PER_FRAME,
        )
    }
}

impl ReplyIngestionBudget {
    /// Creates a budget capped by distinct attempts, approximate bytes, and CPU microseconds.
    pub fn new(max_attempts: usize, max_bytes: usize, max_cpu_micros: u64) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            max_bytes,
            max_cpu_micros,
            viewport_priority: FxHashSet::default(),
            last_viewport_generation: None,
            admitted_attempts: FxHashSet::default(),
            admitted_replies: 0,
            admitted_bytes: 0,
            started: None,
            consecutive_viewport_only_frames: 0,
        }
    }

    /// Resets per-frame counters while preserving viewport priorities and starvation tracking.
    pub fn reset_frame(&mut self) {
        self.admitted_attempts.clear();
        self.admitted_replies = 0;
        self.admitted_bytes = 0;
        self.started = None;
    }

    /// Replaces the viewport tile set when `generation` differs from the previous update.
    /// Returns `true` if the priority set changed and queued replies should be repartitioned.
    pub fn update_viewport_priority(
        &mut self,
        generation: u64,
        fill: &dyn Fn(&mut FxHashSet<WorldTileCoords>),
    ) -> bool {
        if self.last_viewport_generation == Some(generation) {
            return false;
        }
        self.last_viewport_generation = Some(generation);
        self.viewport_priority.clear();
        fill(&mut self.viewport_priority);
        true
    }

    /// Replaces the viewport tile set directly without a topology generation counter.
    #[cfg(test)]
    pub fn set_viewport_priority_for_test(&mut self, visible: FxHashSet<WorldTileCoords>) {
        self.last_viewport_generation = None;
        self.viewport_priority = visible;
    }

    /// Returns whether `coords` belongs to the active viewport priority set.
    #[inline]
    pub fn is_in_viewport(&self, coords: Option<WorldTileCoords>) -> bool {
        coords.is_some_and(|tile| self.viewport_priority.contains(&tile))
    }

    /// Records already-admitted attempts retained in a sibling consumer buffer.
    pub fn seed_admitted_attempts(&mut self, attempts: impl IntoIterator<Item = u64>) {
        for attempt in attempts {
            self.admitted_attempts.insert(attempt);
        }
    }

    /// Returns whether an attempt can be admitted under current limits, recording it when accepted.
    fn try_admit(
        &mut self,
        attempt: Option<u64>,
        bytes: usize,
        attempt_cap: usize,
        elapsed_exceeded: bool,
    ) -> bool {
        if let Some(id) = attempt {
            if self.admitted_attempts.contains(&id) {
                self.record_reply(bytes);
                return true;
            }
        }
        let first_reply = self.admitted_replies == 0 && self.admitted_attempts.is_empty();
        if !first_reply {
            let attempts_full = attempt.is_some() && self.admitted_attempts.len() >= attempt_cap;
            let bytes_full = self.admitted_bytes.saturating_add(bytes) > self.max_bytes;
            if attempts_full || bytes_full || elapsed_exceeded {
                return false;
            }
        }
        if let Some(id) = attempt {
            self.admitted_attempts.insert(id);
        }
        self.record_reply(bytes);
        true
    }

    fn record_reply(&mut self, bytes: usize) {
        if self.started.is_none() {
            self.started = Some(instant::Instant::now());
        }
        self.admitted_replies = self.admitted_replies.saturating_add(1);
        self.admitted_bytes = self.admitted_bytes.saturating_add(bytes);
    }

    fn elapsed_exceeded(&self) -> bool {
        self.max_cpu_micros == 0
            || self
                .started
                .is_some_and(|t| t.elapsed() >= Duration::from_micros(self.max_cpu_micros))
    }

    fn should_reserve_offscreen(&self, has_viewport: bool, has_offscreen: bool) -> bool {
        has_viewport
            && has_offscreen
            && self.consecutive_viewport_only_frames >= MAX_VIEWPORT_ONLY_STREAK
    }

    fn finish_batch(&mut self, admitted_offscreen: bool, has_offscreen_remaining: bool) {
        if admitted_offscreen || !has_offscreen_remaining {
            self.consecutive_viewport_only_frames = 0;
        } else {
            self.consecutive_viewport_only_frames =
                self.consecutive_viewport_only_frames.saturating_add(1);
        }
    }
}

/// Re-partitions queued messages in FIFO order into in-viewport and off-viewport queues.
pub(super) fn repartition_queues<T>(
    viewport: &mut VecDeque<T>,
    off_viewport: &mut VecDeque<T>,
    mut is_priority: impl FnMut(&T) -> bool,
) {
    let mut next_viewport = VecDeque::new();
    let mut next_off = VecDeque::new();
    while let Some(item) = viewport.pop_front() {
        if is_priority(&item) {
            next_viewport.push_back(item);
        } else {
            next_off.push_back(item);
        }
    }
    while let Some(item) = off_viewport.pop_front() {
        if is_priority(&item) {
            next_viewport.push_back(item);
        } else {
            next_off.push_back(item);
        }
    }
    *viewport = next_viewport;
    *off_viewport = next_off;
}

struct TierDrainOps<'a, T> {
    is_cancelled: &'a dyn Fn(&T) -> bool,
    attempt_of: &'a dyn Fn(&T) -> Option<u64>,
    bytes_of: &'a dyn Fn(&T) -> usize,
    on_admit: &'a mut dyn FnMut(T),
}

/// Drains `viewport` before `off_viewport` under `budget`, returning `true` if replies remain deferred.
pub(super) fn drain_budgeted_queues<T>(
    budget: &mut ReplyIngestionBudget,
    viewport: &mut VecDeque<T>,
    off_viewport: &mut VecDeque<T>,
    is_cancelled: impl Fn(&T) -> bool,
    attempt_of: impl Fn(&T) -> Option<u64>,
    bytes_of: impl Fn(&T) -> usize,
    mut on_admit: impl FnMut(T),
) -> bool {
    let has_viewport = !viewport.is_empty();
    let has_offscreen = !off_viewport.is_empty();
    let reserve_offscreen = budget.should_reserve_offscreen(has_viewport, has_offscreen);
    let viewport_attempt_cap = if reserve_offscreen {
        budget.max_attempts.saturating_sub(1)
    } else {
        budget.max_attempts
    };
    let mut ops = TierDrainOps {
        is_cancelled: &is_cancelled,
        attempt_of: &attempt_of,
        bytes_of: &bytes_of,
        on_admit: &mut on_admit,
    };

    let (admitted_vp, vp_halted) = drain_single_tier(
        budget,
        viewport,
        viewport_attempt_cap,
        reserve_offscreen,
        &mut ops,
    );
    let off_cap = if reserve_offscreen && vp_halted {
        budget
            .max_attempts
            .max(budget.admitted_attempts.len().saturating_add(1))
    } else {
        budget.max_attempts
    };
    let (admitted_off, _) = drain_single_tier(budget, off_viewport, off_cap, false, &mut ops);

    let vp_remaining = !viewport.is_empty();
    let off_remaining = !off_viewport.is_empty();
    if admitted_vp || admitted_off {
        budget.finish_batch(admitted_off, off_remaining);
    }
    vp_remaining || off_remaining
}

fn drain_single_tier<T>(
    budget: &mut ReplyIngestionBudget,
    queue: &mut VecDeque<T>,
    attempt_cap: usize,
    skip_first_if_zero_cap: bool,
    ops: &mut TierDrainOps<'_, T>,
) -> (bool, bool) {
    let mut admitted_any = false;
    let mut halted = false;
    let mut deferred = VecDeque::new();
    while let Some(item) = queue.pop_front() {
        if (ops.is_cancelled)(&item) {
            continue;
        }
        let attempt = (ops.attempt_of)(&item);
        let already_admitted = attempt.is_some_and(|id| budget.admitted_attempts.contains(&id));
        if halted && !already_admitted {
            deferred.push_back(item);
            continue;
        }
        if skip_first_if_zero_cap && attempt_cap == 0 && !already_admitted {
            halted = true;
            deferred.push_back(item);
            continue;
        }
        let elapsed_exceeded = budget.elapsed_exceeded();
        if budget.try_admit(
            attempt,
            (ops.bytes_of)(&item),
            attempt_cap,
            elapsed_exceeded,
        ) {
            admitted_any = true;
            (ops.on_admit)(item);
        } else {
            halted = true;
            deferred.push_back(item);
        }
    }
    *queue = deferred;
    (admitted_any, halted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::ZoomLevel;

    #[derive(Debug, PartialEq, Eq)]
    struct Item {
        attempt: Option<u64>,
        bytes: usize,
        id: u32,
    }

    #[test]
    fn viewport_replies_beat_offscreen_under_attempt_and_byte_budget() {
        let mut budget = ReplyIngestionBudget::new(2, 100, 100_000);
        let vp_tile = WorldTileCoords::from((1, 1, ZoomLevel::new(2)));
        let mut visible = FxHashSet::default();
        visible.insert(vp_tile);
        budget.set_viewport_priority_for_test(visible);

        let mut vp = VecDeque::from([
            Item {
                attempt: Some(1),
                bytes: 40,
                id: 10,
            },
            Item {
                attempt: Some(2),
                bytes: 40,
                id: 20,
            },
            Item {
                attempt: Some(3),
                bytes: 40,
                id: 30,
            },
        ]);
        let mut off = VecDeque::from([Item {
            attempt: Some(9),
            bytes: 40,
            id: 90,
        }]);
        let mut admitted = Vec::new();
        let deferred = drain_budgeted_queues(
            &mut budget,
            &mut vp,
            &mut off,
            |_| false,
            |i| i.attempt,
            |i| i.bytes,
            |i| admitted.push(i.id),
        );
        assert!(deferred);
        assert_eq!(admitted, vec![10, 20]);
        assert_eq!(vp.len(), 1);
        assert_eq!(off.len(), 1);

        budget.reset_frame();
        admitted.clear();
        let deferred = drain_budgeted_queues(
            &mut budget,
            &mut vp,
            &mut off,
            |_| false,
            |i| i.attempt,
            |i| i.bytes,
            |i| admitted.push(i.id),
        );
        assert!(!deferred);
        assert_eq!(admitted, vec![30, 90]);
    }

    #[test]
    fn oversized_first_reply_still_admits_and_cpu_cap_defers_rest() {
        let mut budget = ReplyIngestionBudget::new(4, 10, 0);
        let mut vp = VecDeque::from([
            Item {
                attempt: Some(1),
                bytes: 500,
                id: 1,
            },
            Item {
                attempt: Some(2),
                bytes: 1,
                id: 2,
            },
        ]);
        let mut off = VecDeque::new();
        let mut admitted = Vec::new();
        let deferred = drain_budgeted_queues(
            &mut budget,
            &mut vp,
            &mut off,
            |_| false,
            |i| i.attempt,
            |i| i.bytes,
            |i| admitted.push(i.id),
        );
        assert!(deferred);
        assert_eq!(admitted, vec![1]);
        assert_eq!(vp.len(), 1);
    }

    #[test]
    fn sustained_viewport_stream_does_not_starve_offscreen_replies() {
        let mut budget = ReplyIngestionBudget::new(1, 1024, 100_000);
        let mut off = VecDeque::from([Item {
            attempt: Some(99),
            bytes: 10,
            id: 99,
        }]);
        let mut admitted = Vec::new();
        for frame in 1..=5_u64 {
            budget.reset_frame();
            let mut vp = VecDeque::from([Item {
                attempt: Some(frame),
                bytes: 10,
                id: frame as u32,
            }]);
            let _ = drain_budgeted_queues(
                &mut budget,
                &mut vp,
                &mut off,
                |_| false,
                |i| i.attempt,
                |i| i.bytes,
                |i| admitted.push(i.id),
            );
        }
        assert!(admitted.contains(&99));
        assert!(off.is_empty());
    }

    #[test]
    fn sibling_messages_of_admitted_attempt_stay_atomic_in_same_frame() {
        let mut budget = ReplyIngestionBudget::new(1, 50, 100_000);
        let mut vp = VecDeque::from([
            Item {
                attempt: Some(7),
                bytes: 40,
                id: 1,
            },
            Item {
                attempt: Some(8),
                bytes: 40,
                id: 2,
            },
            Item {
                attempt: Some(7),
                bytes: 40,
                id: 3,
            },
        ]);
        let mut off = VecDeque::new();
        let mut admitted = Vec::new();
        let deferred = drain_budgeted_queues(
            &mut budget,
            &mut vp,
            &mut off,
            |_| false,
            |i| i.attempt,
            |i| i.bytes,
            |i| admitted.push(i.id),
        );
        assert!(deferred);
        assert_eq!(admitted, vec![1, 3]);
        assert_eq!(vp.len(), 1);
    }
}
