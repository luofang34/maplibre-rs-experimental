//! Scheduler-backed [`AsyncProcedureCall`] and [`SchedulerContext`] implementation.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    marker::PhantomData,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Mutex,
    },
    vec::IntoIter,
};

use futures::future::AbortHandle;
use rustc_hash::{FxHashMap, FxHashSet};

mod context;
mod dispatch;
pub use context::SchedulerContext;
use dispatch::{
    abort_running_call, register_running_call, remove_running_batch, remove_running_call,
    run_tracked_call, CallDispatch, RunningCalls,
};

use super::{
    budget::{
        drain_budgeted_queues, repartition_queues, ReplyIngestionBudget,
        DEFAULT_MESSAGE_BYTES_ESTIMATE,
    },
    AsyncProcedure, AsyncProcedureCall, CallError, Input, Message, OffscreenKernel,
    OffscreenKernelConfig,
};
use crate::{coords::WorldTileCoords, io::scheduler::Scheduler};

pub(crate) type ArrivalWaker = Arc<dyn Fn() + Send + Sync>;
type SharedArrivalWaker = Arc<Mutex<Option<ArrivalWaker>>>;

/// An APC using a scheduler for execution and an in-process channel for replies.
///
/// Receiving drains in-viewport matches before off-viewport matches under a per-frame
/// [`ReplyIngestionBudget`]. Procedure failures are logged; only preparation and admission
/// failures are returned by [`AsyncProcedureCall::call`].
pub struct SchedulerAsyncProcedureCall<K: OffscreenKernel, S: Scheduler> {
    pub(crate) channel: (Sender<Message>, Receiver<Message>),
    batch_channel: (Sender<Vec<Message>>, Receiver<Vec<Message>>),
    /// Admitted messages retained for sibling consumers in the current frame.
    buffer: RefCell<Vec<Message>>,
    /// Unadmitted in-viewport arrivals staged ahead of off-viewport arrivals.
    queued_viewport: RefCell<VecDeque<Message>>,
    /// Unadmitted off-viewport or unclassified arrivals staged in delivery order.
    queued: RefCell<VecDeque<Message>>,
    /// Per-frame admission budget and active viewport tile priorities.
    reply_budget: RefCell<ReplyIngestionBudget>,
    /// Maps dispatched attempt identifiers to tile coordinates for viewport prioritization.
    attempt_coords: RefCell<FxHashMap<u64, WorldTileCoords>>,
    /// Whether `receive` may admit new messages from channels during the current frame.
    batch_open: Cell<bool>,
    /// Last observed viewport topology generation for lock-free fast-path skipping.
    last_priority_gen: AtomicU64,
    /// When `true` (initial boot), `receive` drains all ready worker results without batch caps.
    boot_unthrottled: AtomicBool,
    scheduler: S,
    phantom_k: PhantomData<K>,
    offscreen_kernel_config: OffscreenKernelConfig,
    /// Tracked calls still running, by attempt, so cancelled calls can be stopped and skipped.
    running: RunningCalls,
    in_flight: Arc<AtomicUsize>,
    active_calls: Arc<AtomicUsize>,
    cancelled: RefCell<FxHashSet<u64>>,
    pub(crate) waker: SharedArrivalWaker,
    style_warmer: Option<fn(&crate::style::Style, OffscreenKernelConfig)>,
}

impl<K: OffscreenKernel, S: Scheduler> SchedulerAsyncProcedureCall<K, S> {
    #[cfg(test)]
    pub(super) fn running(
        &self,
    ) -> std::sync::MutexGuard<'_, FxHashMap<u64, (AbortHandle, Arc<AtomicBool>)>> {
        crate::util::sync::lock_unpoisoned(&self.running)
    }

    #[cfg(test)]
    pub(super) fn cancelled_len(&self) -> usize {
        self.cancelled.borrow().len()
    }

    #[cfg(test)]
    pub(crate) fn batch_open(&self) -> bool {
        self.batch_open.get()
    }

    #[cfg(test)]
    pub(super) fn set_batch_open_for_test(&self, open: bool) {
        self.batch_open.set(open);
    }

    /// Creates an empty reply channel and keeps the worker kernel configuration for future calls.
    pub fn new(scheduler: S, offscreen_kernel_config: OffscreenKernelConfig) -> Self {
        Self {
            channel: mpsc::channel(),
            batch_channel: mpsc::channel(),
            buffer: RefCell::new(Vec::new()),
            queued_viewport: RefCell::new(VecDeque::new()),
            queued: RefCell::new(VecDeque::new()),
            reply_budget: RefCell::new(ReplyIngestionBudget::default()),
            attempt_coords: RefCell::new(FxHashMap::default()),
            batch_open: Cell::new(true),
            last_priority_gen: AtomicU64::new(u64::MAX),
            boot_unthrottled: AtomicBool::new(true),
            phantom_k: PhantomData,
            scheduler,
            offscreen_kernel_config,
            running: Arc::default(),
            in_flight: Arc::default(),
            active_calls: Arc::default(),
            cancelled: RefCell::default(),
            waker: Arc::default(),
            style_warmer: None,
        }
    }

    /// Registers a hook invoked when [`AsyncProcedureCall::warm_style`] runs on a shared-memory
    /// worker pool.
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    pub fn with_style_warmer(
        mut self,
        warmer: fn(&crate::style::Style, OffscreenKernelConfig),
    ) -> Self {
        self.style_warmer = Some(warmer);
        self
    }

    fn is_message_in_viewport(&self, msg: &Message, budget: &ReplyIngestionBudget) -> bool {
        let coords = msg
            .attempt()
            .and_then(|id| self.attempt_coords.borrow().get(&id).copied());
        budget.is_in_viewport(coords)
    }

    fn drain_channels(
        &self,
        viewport: &mut VecDeque<Message>,
        off_viewport: &mut VecDeque<Message>,
        budget: &ReplyIngestionBudget,
    ) {
        let cancelled = self.cancelled.borrow();
        let attempt_coords = self.attempt_coords.borrow();
        let keep = |msg: &Message| !msg.attempt().is_some_and(|id| cancelled.contains(&id));
        let mut route = |msg: Message| {
            let coords = msg
                .attempt()
                .and_then(|id| attempt_coords.get(&id).copied());
            if budget.is_in_viewport(coords) {
                viewport.push_back(msg);
            } else {
                off_viewport.push_back(msg);
            }
        };
        while let Ok(batch) = self.batch_channel.1.try_recv() {
            for item in batch {
                if keep(&item) {
                    route(item);
                }
            }
        }
        while let Ok(item) = self.channel.1.try_recv() {
            if keep(&item) {
                route(item);
            }
        }
        drop(attempt_coords);
        drop(cancelled);
        if viewport.is_empty()
            && off_viewport.is_empty()
            && self.in_flight.load(Ordering::Acquire) == 0
            && self.active_calls.load(Ordering::Acquire) == 0
            && self.buffer.try_borrow().is_ok_and(|b| b.is_empty())
        {
            self.cancelled.borrow_mut().clear();
            self.attempt_coords.borrow_mut().clear();
        }
    }

    #[inline]
    fn is_cancelled(&self, message: &Message) -> bool {
        message
            .attempt()
            .is_some_and(|id| self.cancelled.borrow().contains(&id))
    }

    fn purge_cancelled_local(&self) {
        let mut dropped = Vec::new();
        if let Ok(cancelled) = self.cancelled.try_borrow() {
            if cancelled.is_empty() {
                return;
            }
            prune_cancelled_queue(&self.queued_viewport, &cancelled, &mut dropped);
            prune_cancelled_queue(&self.queued, &cancelled, &mut dropped);
            if let Ok(mut buffer) = self.buffer.try_borrow_mut() {
                dropped.extend(buffer.extract_if(.., |item| {
                    item.attempt().is_some_and(|id| cancelled.contains(&id))
                }));
            }
        }
        drop(dropped);
    }

    fn receive_partitioned<F: FnMut(&Message) -> bool>(
        &self,
        mut filter: F,
        ret: &mut Vec<Message>,
        buffer: &mut Vec<Message>,
    ) {
        let mut viewport = self.queued_viewport.borrow_mut();
        let mut off_viewport = self.queued.borrow_mut();
        let mut budget = self.reply_budget.borrow_mut();
        self.drain_channels(&mut viewport, &mut off_viewport, &budget);
        if self.boot_unthrottled.load(Ordering::Relaxed) {
            for queue in [&mut *viewport, &mut *off_viewport] {
                while let Some(message) = queue.pop_front() {
                    if self.is_cancelled(&message) {
                        continue;
                    }
                    tracing::debug!("Data reached main thread: {message:?}");
                    push_filtered(message, &mut filter, ret, buffer);
                }
            }
            return;
        }
        if viewport.is_empty() && off_viewport.is_empty() {
            return;
        }
        budget.seed_admitted_attempts(buffer.iter().chain(ret.iter()).filter_map(Message::attempt));
        let deferred = drain_budgeted_queues(
            &mut budget,
            &mut viewport,
            &mut off_viewport,
            |msg| self.is_cancelled(msg),
            Message::attempt,
            budgeted_bytes,
            |message| {
                tracing::debug!("Data reached main thread: {message:?}");
                push_filtered(message, &mut filter, ret, buffer);
            },
        );
        if deferred {
            self.batch_open.set(false);
        }
    }
}

/// What a message counts for in the byte limit of a frame.
fn budgeted_bytes(message: &Message) -> usize {
    // The browser's limit is a number of messages in effect: it was set with every one alike.
    if cfg!(target_arch = "wasm32") {
        return DEFAULT_MESSAGE_BYTES_ESTIMATE;
    }
    message.bytes().unwrap_or(DEFAULT_MESSAGE_BYTES_ESTIMATE)
}

fn push_filtered<F: FnMut(&Message) -> bool>(
    message: Message,
    filter: &mut F,
    ret: &mut Vec<Message>,
    buffer: &mut Vec<Message>,
) {
    if filter(&message) {
        ret.push(message);
    } else {
        buffer.push(message);
    }
}

impl<K: OffscreenKernel, S: Scheduler> AsyncProcedureCall<K> for SchedulerAsyncProcedureCall<K, S> {
    type Context = SchedulerContext;
    type ReceiveIterator<F: FnMut(&Message) -> bool> = IntoIter<Message>;

    fn receive<F: FnMut(&Message) -> bool>(&self, mut filter: F) -> Self::ReceiveIterator<F> {
        let mut buffer = self.buffer.borrow_mut();
        // Partial and final tile completions must retain the worker's delivery order.
        let mut ret: Vec<_> = buffer.extract_if(.., |message| filter(message)).collect();

        if !self.batch_open.get() {
            return ret.into_iter();
        }

        self.receive_partitioned(filter, &mut ret, &mut buffer);
        ret.into_iter()
    }

    fn call(
        &self,
        input: Input,
        procedure: AsyncProcedure<K, Self::Context>,
    ) -> Result<(), CallError> {
        let waker = Some(resolve_call_waker(&self.waker));
        let attempt = input.attempt;
        let coords = input.coords;
        let (abort, registration) = AbortHandle::new_pair();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let sent_any = Arc::new(AtomicBool::new(false));
        self.attempt_coords.borrow_mut().insert(attempt, coords);
        register_running_call(
            &self.running,
            &self.in_flight,
            attempt,
            abort,
            cancel_flag.clone(),
        );
        self.active_calls.fetch_add(1, Ordering::AcqRel);
        let dispatch = CallDispatch {
            input,
            procedure,
            config: self.offscreen_kernel_config.clone(),
            sender: self.channel.0.clone(),
            batch_sender: self.batch_channel.0.clone(),
            waker,
            registration,
            cancel_flag,
            sent_any,
            running: self.running.clone(),
            in_flight: self.in_flight.clone(),
            active_calls: self.active_calls.clone(),
        };
        let scheduled = self.scheduler.schedule(move || run_tracked_call(dispatch));
        if scheduled.is_err() {
            // A rejected factory never runs, so nothing else removes its entry.
            self.active_calls.fetch_sub(1, Ordering::AcqRel);
            self.attempt_coords.borrow_mut().remove(&attempt);
            let _ = remove_running_call(&self.running, &self.in_flight, attempt);
        }
        scheduled.map_err(CallError::Schedule)
    }

    fn has_arrivals(&self) -> bool {
        self.batch_open.set(true);
        self.reply_budget.borrow_mut().reset_frame();
        self.has_pending_arrivals()
    }

    fn has_pending_arrivals(&self) -> bool {
        if self.buffer.try_borrow().is_ok_and(|b| !b.is_empty()) {
            return true;
        }
        let mut viewport = self.queued_viewport.borrow_mut();
        let mut off_viewport = self.queued.borrow_mut();
        if !viewport.is_empty() || !off_viewport.is_empty() {
            return true;
        }
        let budget = self.reply_budget.borrow();
        self.drain_channels(&mut viewport, &mut off_viewport, &budget);
        !viewport.is_empty() || !off_viewport.is_empty()
    }

    fn cancel(&self, attempt: u64) {
        self.cancelled.borrow_mut().insert(attempt);
        self.attempt_coords.borrow_mut().remove(&attempt);
        let (removed, _) = remove_running_call(&self.running, &self.in_flight, attempt);
        if let Some((abort, flag)) = removed {
            abort_running_call(abort, flag);
        }
        self.purge_cancelled_local();
    }

    fn cancel_batch(&self, attempts: &[u64]) {
        if attempts.is_empty() {
            return;
        }
        self.cancelled.borrow_mut().extend(attempts.iter().copied());
        {
            let mut coords = self.attempt_coords.borrow_mut();
            for attempt in attempts {
                coords.remove(attempt);
            }
        }
        let batch = remove_running_batch(&self.running, &self.in_flight, attempts);
        for (_, flag) in &batch {
            flag.store(true, Ordering::Release);
        }
        for (abort, _) in batch {
            abort.abort();
        }
        self.purge_cancelled_local();
    }

    fn supports_prewarm(&self) -> bool {
        cfg!(target_arch = "wasm32")
    }

    fn prewarm_call(
        &self,
        _tag: super::ProcedureTag,
        input: Input,
        procedure: AsyncProcedure<K, Self::Context>,
    ) -> Result<(), CallError> {
        self.call(input, procedure)
    }

    fn image_providers(&self) -> Option<&crate::io::source_client::ImageProviders> {
        Some(&self.offscreen_kernel_config.image_providers)
    }

    fn supports_waker(&self) -> bool {
        true
    }

    fn set_waker(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.scheduler.set_main_thread_waker(wake.clone());
        *crate::util::sync::lock_unpoisoned(&self.waker) =
            Some(self.scheduler.wrap_worker_waker(wake));
    }

    fn in_flight_calls(&self) -> usize {
        self.in_flight.load(Ordering::Acquire)
    }

    fn warm_style(&self, style: &crate::style::Style) {
        if let Some(warmer) = self.style_warmer {
            warmer(style, self.offscreen_kernel_config.clone());
        }
    }

    fn set_boot_unthrottled(&self, unthrottled: bool) {
        if self.boot_unthrottled.load(Ordering::Relaxed) != unthrottled {
            self.boot_unthrottled.store(unthrottled, Ordering::Relaxed);
        }
    }

    fn set_viewport_priority(
        &self,
        generation: u64,
        fill: &dyn Fn(&mut FxHashSet<WorldTileCoords>),
    ) {
        if self.last_priority_gen.load(Ordering::Relaxed) == generation {
            return;
        }
        let mut budget = self.reply_budget.borrow_mut();
        let changed = budget.update_viewport_priority(generation, fill);
        self.last_priority_gen.store(generation, Ordering::Relaxed);
        if !changed {
            return;
        }
        let mut viewport = self.queued_viewport.borrow_mut();
        let mut off_viewport = self.queued.borrow_mut();
        if !viewport.is_empty() || !off_viewport.is_empty() {
            repartition_queues(&mut viewport, &mut off_viewport, |msg| {
                self.is_message_in_viewport(msg, &budget)
            });
        }
    }
}

fn prune_cancelled_queue(
    queued: &RefCell<VecDeque<Message>>,
    cancelled: &FxHashSet<u64>,
    dropped: &mut Vec<Message>,
) {
    if let Ok(mut queued) = queued.try_borrow_mut() {
        let len = queued.len();
        for _ in 0..len {
            if let Some(item) = queued.pop_front() {
                if item.attempt().is_some_and(|id| cancelled.contains(&id)) {
                    dropped.push(item);
                } else {
                    queued.push_back(item);
                }
            }
        }
    }
}

fn resolve_call_waker(slot: &SharedArrivalWaker) -> ArrivalWaker {
    if let Some(wake) = crate::util::sync::lock_unpoisoned(slot).clone() {
        return wake;
    }
    let waker_slot = slot.clone();
    Arc::new(move || {
        if let Some(wake) = crate::util::sync::lock_unpoisoned(&waker_slot).clone() {
            wake();
        }
    })
}

#[cfg(test)]
mod tests;
