//! Reusable per-frame scratch buffers and viewport-prioritized batch budget for ST APC.

#![deny(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::time::Duration;

use instant::Instant;
use maplibre::coords::WorldTileCoords;
use rustc_hash::{FxHashMap, FxHashSet};

use super::raw_queue::QueuedMessage;

const BOOT_MAX_DRAIN_ATTEMPTS: usize = 4;
const MAX_VIEWPORT_ONLY_STREAK: u32 = 4;

#[derive(Default)]
pub(super) struct ReceiveScratch {
    pub(super) budget: BatchBudget,
    pub(super) attempt_totals: FxHashMap<u64, usize>,
    pub(super) attempt_coords: FxHashMap<u64, WorldTileCoords>,
    viewport_priority: FxHashSet<WorldTileCoords>,
    last_viewport_gen: Option<u64>,
    priority_queue: Vec<QueuedMessage>,
    offscreen_queue: Vec<QueuedMessage>,
    pub(super) deferred: Vec<QueuedMessage>,
    pub(super) cancel_buckets: Vec<Vec<u64>>,
}

impl ReceiveScratch {
    pub(super) fn record_attempt_coords(&mut self, attempt: u64, coords: WorldTileCoords) {
        self.attempt_coords.insert(attempt, coords);
    }

    pub(super) fn remove_attempt_coords(&mut self, attempt: u64) {
        self.attempt_coords.remove(&attempt);
    }

    pub(super) fn clear_attempt_coords_if_idle(&mut self, idle: bool) {
        if idle {
            self.attempt_coords.clear();
        }
    }

    pub(super) fn update_viewport_priority(
        &mut self,
        generation: u64,
        fill: &dyn Fn(&mut FxHashSet<WorldTileCoords>),
    ) {
        if self.last_viewport_gen == Some(generation) {
            return;
        }
        self.last_viewport_gen = Some(generation);
        self.viewport_priority.clear();
        fill(&mut self.viewport_priority);
    }

    pub(super) fn clear(&mut self) {
        self.attempt_totals.clear();
        self.attempt_coords.clear();
        self.viewport_priority.clear();
        self.last_viewport_gen = None;
        self.priority_queue.clear();
        self.offscreen_queue.clear();
        self.deferred.clear();
        self.cancel_buckets.clear();
        self.budget.reset_cpu_timer();
    }

    fn is_in_viewport(&self, item: &QueuedMessage) -> bool {
        item.attempt()
            .and_then(|id| self.attempt_coords.get(&id).copied())
            .is_some_and(|coords| self.viewport_priority.contains(&coords))
    }

    fn partition_queued(&mut self, received_queued: &mut Vec<QueuedMessage>) {
        self.priority_queue.clear();
        self.offscreen_queue.clear();
        for item in received_queued.drain(..) {
            if self.is_in_viewport(&item) {
                self.priority_queue.push(item);
            } else {
                self.offscreen_queue.push(item);
            }
        }
    }

    pub(super) fn admit_boot_queued<F: FnMut(&maplibre::io::apc::Message) -> bool>(
        &mut self,
        received_queued: &mut Vec<QueuedMessage>,
        buffer: &mut Vec<QueuedMessage>,
        ret: &mut Vec<QueuedMessage>,
        filter: &mut F,
    ) -> bool {
        self.budget.clear_attempts();
        self.deferred.clear();
        self.partition_queued(received_queued);
        for item in self
            .priority_queue
            .drain(..)
            .chain(self.offscreen_queue.drain(..))
        {
            if let Some(id) = item.attempt() {
                if !self.budget.admit_boot_attempt(id) {
                    self.deferred.push(item);
                    continue;
                }
            }
            if item.matches(filter) {
                ret.push(item);
            } else {
                buffer.push(item);
            }
        }
        std::mem::swap(received_queued, &mut self.deferred);
        !received_queued.is_empty()
    }

    pub(super) fn admit_throttled_queued<F: FnMut(&maplibre::io::apc::Message) -> bool>(
        &mut self,
        received_queued: &mut Vec<QueuedMessage>,
        buffer: &mut Vec<QueuedMessage>,
        ret: &mut Vec<QueuedMessage>,
        filter: &mut F,
    ) -> bool {
        self.budget.reset_from_buffer(buffer);
        self.attempt_totals.clear();
        for item in received_queued.iter() {
            if let Some(id) = item.attempt() {
                let entry = self.attempt_totals.entry(id).or_insert(0);
                *entry = entry.saturating_add(item.raw_byte_len());
            }
        }
        self.deferred.clear();
        self.partition_queued(received_queued);
        let reserve_offscreen = self.budget.should_reserve_offscreen(
            !self.priority_queue.is_empty(),
            !self.offscreen_queue.is_empty(),
        );
        let vp_cap = if reserve_offscreen {
            BatchBudget::MAX_RAW_ATTEMPTS.saturating_sub(1)
        } else {
            BatchBudget::MAX_RAW_ATTEMPTS
        };
        let mut vp_state = TierBatchState {
            budget: &mut self.budget,
            attempt_totals: &self.attempt_totals,
            deferred: &mut self.deferred,
            buffer,
            ret,
            filter,
        };
        let (admitted_vp, vp_halted) = admit_tier_items(
            &mut self.priority_queue,
            vp_cap,
            reserve_offscreen,
            &mut vp_state,
        );
        let off_cap = if reserve_offscreen && vp_halted {
            BatchBudget::MAX_RAW_ATTEMPTS.max(self.budget.attempts.len().saturating_add(1))
        } else {
            BatchBudget::MAX_RAW_ATTEMPTS
        };
        let mut off_deferred = Vec::new();
        let mut off_state = TierBatchState {
            budget: &mut self.budget,
            attempt_totals: &self.attempt_totals,
            deferred: &mut off_deferred,
            buffer,
            ret,
            filter,
        };
        let (admitted_off, _) =
            admit_tier_items(&mut self.offscreen_queue, off_cap, false, &mut off_state);
        self.deferred.extend(off_deferred);
        if admitted_vp || admitted_off {
            let has_off_remaining = self.deferred.iter().any(|item| {
                !item
                    .attempt()
                    .and_then(|id| self.attempt_coords.get(&id).copied())
                    .is_some_and(|coords| self.viewport_priority.contains(&coords))
            });
            self.budget.finish_batch(admitted_off, has_off_remaining);
        }
        std::mem::swap(received_queued, &mut self.deferred);
        !received_queued.is_empty()
    }
}

struct TierBatchState<'a, F> {
    budget: &'a mut BatchBudget,
    attempt_totals: &'a FxHashMap<u64, usize>,
    deferred: &'a mut Vec<QueuedMessage>,
    buffer: &'a mut Vec<QueuedMessage>,
    ret: &'a mut Vec<QueuedMessage>,
    filter: &'a mut F,
}

fn admit_tier_items<F: FnMut(&maplibre::io::apc::Message) -> bool>(
    queue: &mut Vec<QueuedMessage>,
    attempt_cap: usize,
    skip_first_if_zero_cap: bool,
    state: &mut TierBatchState<'_, F>,
) -> (bool, bool) {
    let mut admitted_any = false;
    let mut halted = false;
    for item in queue.drain(..) {
        let already_admitted = item
            .attempt()
            .is_some_and(|id| state.budget.attempts.contains(&id));
        if halted && !already_admitted {
            state.deferred.push(item);
            continue;
        }
        if skip_first_if_zero_cap && attempt_cap == 0 && !already_admitted {
            halted = true;
            state.deferred.push(item);
            continue;
        }
        if !state.budget.try_admit_with_cap(
            item.attempt(),
            item.raw_byte_len(),
            state.attempt_totals,
            attempt_cap,
        ) {
            halted = true;
            state.deferred.push(item);
            continue;
        }
        admitted_any = true;
        if item.matches(state.filter) {
            state.ret.push(item);
        } else {
            state.buffer.push(item);
        }
    }
    (admitted_any, halted)
}

#[derive(Default)]
pub(super) struct BatchBudget {
    bytes: usize,
    attempts: FxHashSet<u64>,
    msgs: usize,
    started: Option<Instant>,
    consecutive_viewport_only_frames: u32,
}

impl BatchBudget {
    const MAX_RAW_BYTES: usize = 768 * 1024;
    const MAX_RAW_MESSAGES: usize = 16;
    const MAX_RAW_ATTEMPTS: usize = 3;
    const MAX_CPU_MICROS: u64 = 1_500;

    pub(super) fn admit_boot_attempt(&mut self, id: u64) -> bool {
        if !self.attempts.contains(&id) && self.attempts.len() >= BOOT_MAX_DRAIN_ATTEMPTS {
            return false;
        }
        self.attempts.insert(id);
        true
    }

    pub(super) fn clear_attempts(&mut self) {
        self.attempts.clear();
    }

    pub(super) fn reset_cpu_timer(&mut self) {
        self.started = None;
    }

    pub(super) fn reset_from_buffer(&mut self, buffer: &[QueuedMessage]) {
        self.bytes = buffer.iter().map(QueuedMessage::raw_byte_len).sum();
        self.attempts.clear();
        for item in buffer {
            if let Some(id) = item.attempt() {
                self.attempts.insert(id);
            }
        }
        self.msgs = buffer.len();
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

    fn cpu_exhausted(&self) -> bool {
        self.started
            .is_some_and(|t| t.elapsed() >= Duration::from_micros(Self::MAX_CPU_MICROS))
    }

    fn try_admit_with_cap(
        &mut self,
        attempt: Option<u64>,
        raw_byte_len: usize,
        attempt_totals: &FxHashMap<u64, usize>,
        attempt_cap: usize,
    ) -> bool {
        let elapsed_hit = self.cpu_exhausted();
        let admit = match attempt {
            None => {
                self.attempts.is_empty() && self.msgs == 0
                    || (!elapsed_hit
                        && self.msgs < Self::MAX_RAW_MESSAGES
                        && self.bytes < Self::MAX_RAW_BYTES)
            }
            Some(id) => {
                self.attempts.contains(&id)
                    || (self.attempts.is_empty() && self.msgs == 0)
                    || (!elapsed_hit
                        && self.attempts.len() < attempt_cap
                        && self.msgs < Self::MAX_RAW_MESSAGES
                        && self
                            .bytes
                            .saturating_add(attempt_totals.get(&id).copied().unwrap_or(0))
                            <= Self::MAX_RAW_BYTES)
            }
        };
        if admit {
            if self.started.is_none() {
                self.started = Some(Instant::now());
            }
            if let Some(id) = attempt {
                self.attempts.insert(id);
            }
            self.msgs = self.msgs.saturating_add(1);
            self.bytes = self.bytes.saturating_add(raw_byte_len);
        }
        admit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_budget_always_admits_first_oversized_attempt_then_defers() {
        let mut budget = BatchBudget::default();
        let mut totals = FxHashMap::default();
        totals.insert(1, BatchBudget::MAX_RAW_BYTES + 1024);
        totals.insert(2, 64);

        assert!(budget.try_admit_with_cap(Some(1), BatchBudget::MAX_RAW_BYTES + 1024, &totals, 3));
        assert!(
            budget.try_admit_with_cap(Some(1), 64, &totals, 3),
            "sibling message for admitted attempt stays atomic"
        );
        assert!(!budget.try_admit_with_cap(Some(2), 64, &totals, 3));
    }

    #[test]
    fn batch_budget_anti_starvation_triggers_after_viewport_streak() {
        let mut budget = BatchBudget::default();
        for _ in 0..MAX_VIEWPORT_ONLY_STREAK {
            assert!(!budget.should_reserve_offscreen(true, true));
            budget.finish_batch(false, true);
        }
        assert!(budget.should_reserve_offscreen(true, true));
        budget.finish_batch(true, true);
        assert!(!budget.should_reserve_offscreen(true, true));
    }
}
