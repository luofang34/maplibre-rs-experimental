use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    task::Wake,
};

use super::*;

struct CountWake(AtomicUsize);

impl Wake for CountWake {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn permit_state_reserves_upfront_blocks_at_limit_and_wakes_waiter_on_release() {
    let counter = Arc::new(CountWake(AtomicUsize::new(0)));
    let waker = Waker::from(counter.clone());
    let mut state = PermitState::default();

    assert!(state.poll_acquire(2, &waker).is_ready());
    assert!(state.poll_acquire(2, &waker).is_ready());
    assert_eq!(state.in_use, 2);

    // Waiters block at limit, deduplicate identical wakers, and all wake on release so an
    // aborted front waiter cannot starve followers.
    let counter2 = Arc::new(CountWake(AtomicUsize::new(0)));
    let waker2 = Waker::from(counter2.clone());
    assert!(state.poll_acquire(2, &waker).is_pending());
    assert!(state.poll_acquire(2, &waker).is_pending());
    assert!(state.poll_acquire(2, &waker2).is_pending());
    assert_eq!(state.waiters.len(), 2);

    for w in state.release() {
        w.wake();
    }
    assert_eq!(state.in_use, 1);
    assert_eq!(counter.0.load(Ordering::Relaxed), 1);
    assert_eq!(counter2.0.load(Ordering::Relaxed), 1);
    assert!(state.poll_acquire(2, &waker).is_ready());
    assert_eq!(state.in_use, 2);
}

#[test]
fn pending_upload_permits_deduplicates_and_releases_when_not_deferred() {
    use crate::coords::WorldTileCoords;

    let t0 = WorldTileCoords {
        x: 1,
        y: 2,
        z: 14.into(),
    };
    let t1 = WorldTileCoords {
        x: 2,
        y: 2,
        z: 14.into(),
    };
    let mut queue = PermitQueue::default();
    assert!(queue.is_empty());

    queue.push(t0, "first");
    queue.push(t0, "replaced");
    queue.push(t1, "second");
    assert_eq!(queue.0, vec![(t0, "replaced"), (t1, "second")]);

    // While upload budget deferred tiles, only visible still-pending coords remain.
    queue.retain_deferred(true, |coords| coords == t1);
    assert_eq!(queue.0, vec![(t1, "second")]);

    // As soon as a frame ends without deferral, all permits release to prevent deadlock.
    queue.retain_deferred(false, |_| true);
    assert!(queue.is_empty());

    queue.push(t0, "readded");
    queue.clear();
    assert!(queue.is_empty());
}

#[test]
fn heavy_tile_limit_throttles_above_threshold_and_drains_cleanly() {
    assert_eq!(heavy_tile_limit_for_pages(0), 4);
    assert_eq!(heavy_tile_limit_for_pages(895), 4);
    assert_eq!(heavy_tile_limit_for_pages(896), 2);
    assert_eq!(heavy_tile_limit_for_pages(1024), 2);

    let counter = Arc::new(CountWake(AtomicUsize::new(0)));
    let waker = Waker::from(counter.clone());
    let mut state = PermitState::default();
    for _ in 0..4 {
        assert!(state.poll_acquire(4, &waker).is_ready());
    }
    assert_eq!(state.in_use, 4);

    // Tightening limit mid-flight blocks new work until in-flight count drains below 2.
    assert!(state
        .poll_acquire(heavy_tile_limit_for_pages(896), &waker)
        .is_pending());
    for w in state.release() {
        w.wake();
    }
    assert_eq!(state.in_use, 3);
    assert!(state
        .poll_acquire(heavy_tile_limit_for_pages(896), &waker)
        .is_pending());
    for w in state.release() {
        w.wake();
    }
    assert_eq!(state.in_use, 2);
    assert!(state
        .poll_acquire(heavy_tile_limit_for_pages(896), &waker)
        .is_pending());
    for w in state.release() {
        w.wake();
    }
    assert_eq!(state.in_use, 1);
    assert!(state
        .poll_acquire(heavy_tile_limit_for_pages(896), &waker)
        .is_ready());
    assert_eq!(state.in_use, 2);
}

#[test]
fn shared_and_dem_tile_limits_tighten_at_memory_threshold() {
    assert_eq!(shared_tile_limit_for_pages(0), 8);
    assert_eq!(shared_tile_limit_for_pages(895), 8);
    assert_eq!(shared_tile_limit_for_pages(896), 4);
    assert_eq!(shared_tile_limit_for_pages(1024), 4);

    assert_eq!(dem_tile_limit_for_pages(0), 4);
    assert_eq!(dem_tile_limit_for_pages(895), 4);
    assert_eq!(dem_tile_limit_for_pages(896), 2);
    assert_eq!(dem_tile_limit_for_pages(1024), 2);
}

#[test]
fn mt_memory_policy_tiers_scale_by_device_memory_gib() {
    let low = MtMemoryPolicy::for_device_memory_gib(Some(2));
    assert_eq!(low, MtMemoryPolicy::CONSERVATIVE_24_MIB);
    assert_eq!(low.throttle_pages(), 384);
    assert_eq!(low.dem_limit(383), 2);
    assert_eq!(low.dem_limit(384), 1);

    let mid = MtMemoryPolicy::for_device_memory_gib(Some(4));
    assert_eq!(mid, MtMemoryPolicy::BALANCED_40_MIB);
    assert_eq!(mid.throttle_pages(), 640);
    assert_eq!(mid.dem_limit(639), 3);
    assert_eq!(mid.dem_limit(640), 1);

    let high = MtMemoryPolicy::for_device_memory_gib(Some(8));
    assert_eq!(high, MtMemoryPolicy::STANDARD_56_MIB);
    assert_eq!(MtMemoryPolicy::for_device_memory_gib(None), high);
    assert_eq!(high.throttle_pages(), 896);
    assert_eq!(high.heavy_limit(895), 4);
    assert_eq!(high.heavy_limit(896), 2);
    assert_eq!(high.dem_limit(895), 4);
    assert_eq!(high.dem_limit(896), 2);
    assert_eq!(high.shared_limit(895), 8);
    assert_eq!(high.shared_limit(896), 4);
}

#[test]
fn dem_limiter_is_independent_from_heavy_vector_limiter() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let _heavy = acquire_heavy_tile_slot().await;
        let dem1 = acquire_dem_tile_slot().await;
        let dem2 = acquire_dem_tile_slot().await;
        drop((dem1, dem2));
        let _dem3 = acquire_dem_tile_slot().await;
    });
}

#[test]
fn native_decodes_follow_the_cores_within_bounds_and_the_memory_left() {
    use super::native::decode_limit;
    use crate::tcs::memory_budget::MemoryPressure::{Comfortable, Critical, Low};

    for (cores, most, pressure, limit) in [
        (1, 4, Comfortable, 1),
        (2, 4, Comfortable, 1),
        (4, 4, Comfortable, 2),
        (8, 4, Comfortable, 4),
        (64, 4, Comfortable, 4),
        (64, 2, Comfortable, 2),
        (64, 4, Low, 2),
        (64, 2, Low, 1),
        (1, 4, Low, 1),
        (64, 4, Critical, 1),
    ] {
        assert_eq!(
            decode_limit(cores, most, pressure),
            limit,
            "{cores} cores, at most {most}, {pressure:?}"
        );
    }
}

#[test]
fn as_many_tiles_are_decoded_at_once_as_the_cores_allow() {
    use futures::FutureExt as _;

    use super::native::{decode_limit, MOST_DECODES};
    use crate::tcs::memory_budget::MemoryPressure;

    // A gate of its own and a fixed limit: tests running beside this one may hold the slots of
    // the process or be short of memory.
    static GATE: LazyLock<Mutex<PermitState>> =
        LazyLock::new(|| Mutex::new(PermitState::default()));
    let enters = || {
        acquire_slot(&GATE, comfortable_decode_limit)
            .now_or_never()
            .is_some()
    };
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    for slot in 0..decode_limit(cores, MOST_DECODES, MemoryPressure::Comfortable) {
        assert!(enters(), "slot {slot} is free on {cores} cores");
    }
    assert!(!enters(), "the next tile waits");
    release_slot(&GATE);
    assert!(enters(), "a finished tile lets the next one in");
}
