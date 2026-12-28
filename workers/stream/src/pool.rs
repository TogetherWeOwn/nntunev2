use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lane {
    Playback,
    Prefetch,
    Ingest,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct LeaseId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ErrorEpoch(u64);

#[derive(Clone, Default)]
pub(crate) struct ErrorClock(Arc<AtomicU64>);

impl ErrorClock {
    pub(crate) fn read(&self) -> ErrorEpoch {
        ErrorEpoch(self.0.load(Ordering::Acquire))
    }
}

enum Outcome {
    Failure,
    ProbeResponse,
    Success(ErrorEpoch),
}

#[derive(Debug)]
pub struct Lease {
    pub id: LeaseId,
    pub lane: Lane,
    guard: SlotGuard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrphanedPlay {
    pub user_id: String,
    pub track_id: String,
    pub bytes: u64,
    pub trace_id: Option<String>,
}

#[derive(Debug, Default)]
struct SlotState {
    active: HashMap<LeaseId, bool>,
    probe_in_flight: Option<LeaseId>,
}

impl SlotState {
    fn register(&mut self) -> LeaseId {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = LeaseId(NEXT.fetch_add(1, Ordering::Relaxed));
        self.active.insert(id, true);
        id
    }
}

#[derive(Debug)]
struct SlotGuard {
    slots: Arc<Mutex<SlotState>>,
    id: LeaseId,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.slots.lock() {
            state.active.remove(&self.id);
            if state.probe_in_flight == Some(self.id) {
                state.probe_in_flight = None;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolError {
    Quarantined { retry_after_ms: u64 },
    Exhausted,
}

pub const HARD_MAX_CONNS: u32 = 50;

pub fn effective_cap(provider_cap: u32, plan_cap: u32) -> u32 {
    provider_cap.min(plan_cap).clamp(1, HARD_MAX_CONNS)
}

pub const CIRCUIT_FAILURE_THRESHOLD: u32 = 3;
pub const CIRCUIT_WINDOW_MS: u64 = 30_000;
pub const CIRCUIT_OPEN_MS: u64 = 30_000;
pub const HALF_OPEN_PROBE_RETRY_MS: u64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

pub struct Pool<C> {
    capacity: u32,
    slots: Arc<Mutex<SlotState>>,
    orphaned: Arc<Mutex<Vec<OrphanedPlay>>>,
    idle: Vec<C>,
    connects: u64,
    reuses: u64,
    consecutive_errors: u32,
    provider_error_epoch: ErrorClock,
    window_start_ms: Option<u64>,
    quarantined_until_ms: Option<u64>,
    now_ms: u64,
}

impl<C> Pool<C> {
    pub fn new(capacity: u32) -> Self {
        Self {
            capacity: capacity.clamp(1, HARD_MAX_CONNS),
            slots: Arc::new(Mutex::new(SlotState::default())),
            orphaned: Arc::new(Mutex::new(Vec::new())),
            idle: Vec::new(),
            connects: 0,
            reuses: 0,
            consecutive_errors: 0,
            provider_error_epoch: ErrorClock::default(),
            window_start_ms: None,
            quarantined_until_ms: None,
            now_ms: 0,
        }
    }

    fn in_use_locked(&self) -> u32 {
        self.slots
            .lock()
            .map(|s| s.active.len() as u32)
            .unwrap_or(u32::MAX)
    }

    fn reserve(lane: Lane) -> u32 {
        match lane {
            Lane::Playback => 0,
            Lane::Prefetch | Lane::Ingest => 1,
        }
    }

    pub fn can_acquire(&self, lane: Lane) -> bool {
        let circuit_state = self.circuit_state();
        if circuit_state == CircuitState::Open {
            return false;
        }
        let Ok(state) = self.slots.lock() else {
            return false;
        };
        let is_probe = circuit_state == CircuitState::HalfOpen
            && matches!(lane, Lane::Playback | Lane::Ingest)
            && state.probe_in_flight.is_none();
        if circuit_state == CircuitState::HalfOpen && !is_probe {
            return false;
        }
        let reserve = if is_probe { 0 } else { Self::reserve(lane) };
        state.active.len() as u32 + reserve < self.capacity
    }

    pub fn try_acquire(&mut self, lane: Lane) -> Result<Lease, PoolError> {
        let is_probe = if let Some(until) = self.quarantined_until_ms {
            if self.now_ms < until {
                return Err(PoolError::Quarantined {
                    retry_after_ms: until - self.now_ms,
                });
            }
            self.consecutive_errors >= CIRCUIT_FAILURE_THRESHOLD
        } else {
            false
        };
        let mut state = match self.slots.lock() {
            Ok(state) => state,
            Err(_) => return Err(PoolError::Exhausted),
        };
        if is_probe
            && (!matches!(lane, Lane::Playback | Lane::Ingest) || state.probe_in_flight.is_some())
        {
            return Err(PoolError::Quarantined {
                retry_after_ms: HALF_OPEN_PROBE_RETRY_MS,
            });
        }
        let reserve = if is_probe { 0 } else { Self::reserve(lane) };
        if state.active.len() as u32 + reserve >= self.capacity {
            return if is_probe {
                Err(PoolError::Quarantined {
                    retry_after_ms: HALF_OPEN_PROBE_RETRY_MS,
                })
            } else {
                Err(PoolError::Exhausted)
            };
        }
        let id = state.register();
        let lease = Lease {
            id,
            lane,
            guard: SlotGuard {
                slots: Arc::clone(&self.slots),
                id,
            },
        };
        if is_probe {
            state.probe_in_flight = Some(id);
        }
        Ok(lease)
    }

    pub fn take_idle(&mut self) -> Option<C> {
        self.idle.pop()
    }

    pub(crate) fn record_reuse(&mut self) {
        self.reuses += 1;
    }

    pub fn record_connect(&mut self) {
        self.connects += 1;
    }

    pub fn release(&mut self, lease: Lease, conn: Option<C>) {
        if !Arc::ptr_eq(&lease.guard.slots, &self.slots) {
            return;
        }
        drop(lease);
        if let Some(conn) = conn {
            if (self.idle.len() as u32) < self.capacity {
                self.idle.push(conn);
            }
        }
    }

    pub fn push_orphan(&mut self, play: OrphanedPlay) {
        if let Ok(mut orphaned) = self.orphaned.lock() {
            orphaned.push(play);
        }
    }

    pub fn orphan_sink(&self) -> Arc<Mutex<Vec<OrphanedPlay>>> {
        Arc::clone(&self.orphaned)
    }

    pub fn take_orphaned(&mut self) -> Vec<OrphanedPlay> {
        self.orphaned
            .lock()
            .map(|mut orphaned| std::mem::take(&mut *orphaned))
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn record_provider_error(&mut self) {
        let Ok(mut state) = self.slots.lock() else {
            return;
        };
        let guard = SlotGuard {
            slots: Arc::clone(&self.slots),
            id: state.register(),
        };
        drop(state);
        self.record_provider_error_for(guard.id);
    }

    pub(crate) fn provider_error_epoch_source(&self) -> ErrorClock {
        self.provider_error_epoch.clone()
    }

    pub(crate) fn provider_error_epoch(&self) -> ErrorEpoch {
        self.provider_error_epoch.read()
    }

    pub fn record_provider_error_for(&mut self, lease_id: LeaseId) {
        self.settle(lease_id, Outcome::Failure);
    }

    pub fn record_probe_success_for(&mut self, lease_id: LeaseId) -> bool {
        self.settle(lease_id, Outcome::ProbeResponse)
    }

    pub(crate) fn record_success_for_if_epoch_matches(
        &mut self,
        lease_id: LeaseId,
        epoch: ErrorEpoch,
    ) -> bool {
        self.settle(lease_id, Outcome::Success(epoch))
    }

    fn settle(&mut self, id: LeaseId, outcome: Outcome) -> bool {
        let Ok(mut state) = self.slots.lock() else {
            return false;
        };
        if state.active.get(&id) != Some(&true) {
            return false;
        }
        let probe = state.probe_in_flight;
        match outcome {
            Outcome::Failure => {
                state.active.insert(id, false);
                match self.circuit_state() {
                    CircuitState::Open => return false,
                    CircuitState::HalfOpen if probe.is_none() => return false,
                    CircuitState::HalfOpen => state.probe_in_flight = None,
                    CircuitState::Closed => {
                        if self.window_start_ms.is_none_or(|start| {
                            self.now_ms.saturating_sub(start) > CIRCUIT_WINDOW_MS
                        }) {
                            self.window_start_ms = Some(self.now_ms);
                            self.consecutive_errors = 0;
                        }
                        self.consecutive_errors += 1;
                    }
                }
                self.provider_error_epoch.0.fetch_add(1, Ordering::AcqRel);
                if self.consecutive_errors >= CIRCUIT_FAILURE_THRESHOLD {
                    self.quarantined_until_ms = Some(self.now_ms.saturating_add(CIRCUIT_OPEN_MS));
                }
                return false;
            }
            Outcome::ProbeResponse if probe != Some(id) => return false,
            Outcome::Success(epoch) if epoch != self.provider_error_epoch() => return false,
            _ => {}
        }
        let recovered = self.quarantined_until_ms.is_some();
        if recovered {
            if probe != Some(id) {
                return false;
            }
            for (lease, active) in &mut state.active {
                *active = *lease == id;
            }
            state.probe_in_flight = None;
        }
        self.consecutive_errors = 0;
        self.window_start_ms = None;
        self.quarantined_until_ms = None;
        recovered
    }

    #[cfg(test)]
    fn record_success_for(&mut self, id: LeaseId) -> bool {
        self.record_success_for_if_epoch_matches(id, self.provider_error_epoch())
    }

    pub fn advance(&mut self, ms: u64) {
        self.now_ms = self.now_ms.saturating_add(ms);
    }

    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    pub fn in_use(&self) -> u32 {
        self.in_use_locked()
    }

    pub fn idle(&self) -> usize {
        self.idle.len()
    }

    pub fn connects(&self) -> u64 {
        self.connects
    }

    pub fn reuses(&self) -> u64 {
        self.reuses
    }

    pub fn quarantined(&self) -> bool {
        match self.quarantined_until_ms {
            Some(until) => self.now_ms < until,
            None => false,
        }
    }

    pub fn circuit_state(&self) -> CircuitState {
        match self.quarantined_until_ms {
            Some(until) if self.now_ms < until => CircuitState::Open,
            Some(_) if self.consecutive_errors >= CIRCUIT_FAILURE_THRESHOLD => {
                CircuitState::HalfOpen
            }
            _ => CircuitState::Closed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_cap_takes_the_minimum() {
        assert_eq!(effective_cap(10, 4), 4);
        assert_eq!(effective_cap(2, 30), 2);
    }

    #[test]
    fn effective_cap_clamps_to_sane_bounds() {
        assert_eq!(effective_cap(0, 0), 1);
        assert_eq!(effective_cap(500, 900), HARD_MAX_CONNS);
    }

    type TestPool = Pool<u32>;

    #[test]
    fn warm_connection_is_handed_back_not_redialed() {
        let mut pool = TestPool::new(4);
        let lease = pool.try_acquire(Lane::Playback).expect("first acquire");
        assert_eq!(pool.take_idle(), None, "nothing warm yet");
        pool.record_connect();
        pool.release(lease, Some(7));
        assert_eq!(pool.idle(), 1);
        let lease2 = pool.try_acquire(Lane::Playback).expect("second acquire");
        assert_eq!(pool.take_idle(), Some(7), "same connection comes back");
        assert_eq!(pool.reuses(), 0, "take alone is not a successful reuse");
        pool.record_reuse();
        assert_eq!((pool.connects(), pool.reuses()), (1, 1));
        pool.release(lease2, Some(7));
    }

    #[test]
    fn dropping_a_lease_without_release_still_frees_its_slot() {
        let mut pool = TestPool::new(1);
        {
            let _lease = pool.try_acquire(Lane::Playback).expect("acquire");
            assert_eq!(pool.in_use(), 1);
        }
        assert_eq!(pool.in_use(), 0);
        pool.try_acquire(Lane::Playback)
            .expect("slot freed by drop");
    }

    #[test]
    fn failed_connection_is_dropped_not_parked() {
        let mut pool = TestPool::new(2);
        let lease = pool.try_acquire(Lane::Playback).expect("acquire");
        pool.release(lease, None);
        assert_eq!(pool.idle(), 0);
        assert_eq!(pool.in_use(), 0);
    }

    #[test]
    fn prefetch_and_ingest_always_leave_a_slot_for_playback() {
        let mut pool = TestPool::new(1);
        assert!(matches!(
            pool.try_acquire(Lane::Prefetch),
            Err(PoolError::Exhausted)
        ));
        assert!(matches!(
            pool.try_acquire(Lane::Ingest),
            Err(PoolError::Exhausted)
        ));
        assert!(!pool.can_acquire(Lane::Prefetch));
        pool.try_acquire(Lane::Playback)
            .expect("playback still gets the only slot");

        let mut pool = TestPool::new(2);
        let prefetch = pool.try_acquire(Lane::Prefetch).expect("one prefetch");
        assert!(matches!(
            pool.try_acquire(Lane::Prefetch),
            Err(PoolError::Exhausted)
        ));
        assert!(matches!(
            pool.try_acquire(Lane::Ingest),
            Err(PoolError::Exhausted)
        ));
        pool.try_acquire(Lane::Playback)
            .expect("playback takes the reserved slot");
        pool.release(prefetch, None);
    }

    #[test]
    fn open_breaker_holds_for_the_open_interval_then_admits_a_probe() {
        use super::CIRCUIT_OPEN_MS;
        let mut pool = TestPool::new(2);
        for _ in 0..super::CIRCUIT_FAILURE_THRESHOLD {
            pool.record_provider_error();
        }
        assert!(pool.quarantined());
        let err = pool.try_acquire(Lane::Playback).expect_err("quarantined");
        assert_eq!(
            err,
            PoolError::Quarantined {
                retry_after_ms: CIRCUIT_OPEN_MS
            }
        );
        pool.advance(CIRCUIT_OPEN_MS - 1);
        assert!(pool.quarantined());
        assert_eq!(pool.circuit_state(), super::CircuitState::Open);
        pool.advance(1);
        assert!(!pool.quarantined());
        assert_eq!(pool.circuit_state(), super::CircuitState::HalfOpen);
        let probe = pool.try_acquire(Lane::Playback).expect("probe admitted");

        pool.advance(1);
        pool.record_provider_error_for(probe.id);
        pool.release(probe, None);
        assert_eq!(pool.circuit_state(), super::CircuitState::Open);
        let err = pool
            .try_acquire(Lane::Playback)
            .expect_err("failed probe keeps the breaker open");
        assert_eq!(
            err,
            PoolError::Quarantined {
                retry_after_ms: CIRCUIT_OPEN_MS
            }
        );
    }

    #[test]
    fn half_open_gate_tracks_the_probe_not_unrelated_leases() {
        use super::{CIRCUIT_OPEN_MS, HALF_OPEN_PROBE_RETRY_MS};
        let mut pool = TestPool::new(3);
        let existing = pool.try_acquire(Lane::Playback).expect("existing lease");
        for _ in 0..super::CIRCUIT_FAILURE_THRESHOLD {
            pool.record_provider_error();
        }
        pool.advance(CIRCUIT_OPEN_MS);

        {
            let probe = pool.try_acquire(Lane::Playback).expect("probe admitted");
            assert_eq!(pool.in_use(), 2, "existing lease does not block probe");
            let err = pool
                .try_acquire(Lane::Playback)
                .expect_err("only one half-open probe may be in flight");
            assert_eq!(
                err,
                PoolError::Quarantined {
                    retry_after_ms: HALF_OPEN_PROBE_RETRY_MS
                }
            );
            assert!(!pool.can_acquire(Lane::Playback));
            drop(probe);
        }

        let next_probe = pool
            .try_acquire(Lane::Playback)
            .expect("dropping the probe clears its in-flight marker");
        assert!(pool.record_probe_success_for(next_probe.id));
        pool.release(next_probe, None);
        pool.release(existing, None);
    }

    #[test]
    fn half_open_probe_waits_for_capacity_with_a_retry_hint() {
        use super::{CIRCUIT_OPEN_MS, HALF_OPEN_PROBE_RETRY_MS};

        let mut pool = TestPool::new(1);
        let existing = pool.try_acquire(Lane::Playback).expect("existing lease");
        for _ in 0..super::CIRCUIT_FAILURE_THRESHOLD {
            pool.record_provider_error();
        }
        pool.advance(CIRCUIT_OPEN_MS);

        assert!(!pool.can_acquire(Lane::Playback));
        assert_eq!(
            pool.try_acquire(Lane::Playback)
                .expect_err("full pool cannot run the probe"),
            PoolError::Quarantined {
                retry_after_ms: HALF_OPEN_PROBE_RETRY_MS
            }
        );

        pool.release(existing, None);
        let probe = pool
            .try_acquire(Lane::Playback)
            .expect("probe runs once capacity is available");
        assert!(pool.record_probe_success_for(probe.id));
        pool.release(probe, None);
    }

    #[test]
    fn orphaned_plays_queue_at_pool_level_and_drain_once() {
        let mut pool = TestPool::new(2);
        pool.push_orphan(OrphanedPlay {
            user_id: "u".into(),
            track_id: "t".into(),
            bytes: 7,
            trace_id: None,
        });
        pool.orphan_sink()
            .lock()
            .expect("sink lock")
            .push(OrphanedPlay {
                user_id: "u".into(),
                track_id: "t".into(),
                bytes: 8,
                trace_id: None,
            });
        let drained = pool.take_orphaned();
        assert_eq!(
            drained.iter().map(|o| o.bytes).sum::<u64>(),
            15,
            "both records drain together"
        );
        assert!(pool.take_orphaned().is_empty(), "drain is once-only");
    }

    #[test]
    fn success_clears_quarantine() {
        let mut pool = TestPool::new(2);
        for _ in 0..super::CIRCUIT_FAILURE_THRESHOLD {
            pool.record_provider_error();
        }
        assert!(pool.quarantined());
        pool.advance(super::CIRCUIT_OPEN_MS);
        let probe = pool.try_acquire(Lane::Playback).expect("recovery probe");
        assert!(pool.record_probe_success_for(probe.id));
        assert!(!pool.quarantined());
        assert_eq!(pool.circuit_state(), super::CircuitState::Closed);
        pool.try_acquire(Lane::Playback)
            .expect("acquire after reset");
    }

    #[test]
    fn stale_lease_success_while_open_leaves_the_breaker_open() {
        use super::{CircuitState, CIRCUIT_OPEN_MS};
        let mut pool = TestPool::new(2);
        let stale = pool.try_acquire(Lane::Playback).expect("stale lease");
        for _ in 0..super::CIRCUIT_FAILURE_THRESHOLD {
            pool.record_provider_error();
        }
        assert!(pool.quarantined());
        pool.record_success_for(stale.id);
        assert!(
            pool.quarantined(),
            "a stale lease must not close an open breaker"
        );
        assert_eq!(pool.circuit_state(), CircuitState::Open);
        pool.release(stale, None);
        pool.advance(CIRCUIT_OPEN_MS);
        assert_eq!(pool.circuit_state(), CircuitState::HalfOpen);
    }

    #[test]
    fn closed_state_success_still_clears_the_streak() {
        let mut pool = TestPool::new(2);
        let lease = pool.try_acquire(Lane::Playback).expect("lease");
        pool.record_provider_error();
        pool.record_provider_error();
        pool.record_success_for(lease.id);
        pool.release(lease, None);
        pool.record_provider_error();
        pool.record_provider_error();
        assert!(
            !pool.quarantined(),
            "a closed-state success restarts the streak"
        );
    }

    #[test]
    fn late_failure_while_open_holds_the_breaker_for_its_probe() {
        use super::{CircuitState, PoolError, CIRCUIT_OPEN_MS};
        let mut pool = TestPool::new(4);
        let stale = pool.try_acquire(Lane::Playback).expect("pre-outage lease");
        pool.record_provider_error();
        pool.advance(10_000);
        pool.record_provider_error();
        pool.advance(10_000);
        pool.record_provider_error();
        assert_eq!(pool.circuit_state(), CircuitState::Open);
        pool.advance(CIRCUIT_OPEN_MS - 5_000);
        pool.record_provider_error_for(stale.id);
        pool.release(stale, None);
        pool.advance(5_000);
        assert!(!pool.quarantined());
        assert_eq!(pool.circuit_state(), CircuitState::HalfOpen);
        let probe = pool.try_acquire(Lane::Playback).expect("probe admitted");
        assert!(
            matches!(
                pool.try_acquire(Lane::Playback),
                Err(PoolError::Quarantined { .. })
            ),
            "half-open still admits only one probe"
        );
        pool.record_success_for(probe.id);
        assert_eq!(pool.circuit_state(), CircuitState::Closed);
        pool.release(probe, None);
    }

    #[test]
    fn first_segment_probe_success_only_settles_the_probe() {
        use super::{CircuitState, CIRCUIT_FAILURE_THRESHOLD, CIRCUIT_OPEN_MS};
        let mut pool = TestPool::new(4);
        pool.record_provider_error();
        pool.record_provider_error();
        let lease = pool.try_acquire(Lane::Playback).expect("lease");
        pool.record_probe_success_for(lease.id);
        assert_eq!(pool.circuit_state(), CircuitState::Closed);
        pool.release(lease, None);
        pool.record_provider_error();
        assert!(
            pool.quarantined(),
            "2 failures + mid-track failure must open the breaker"
        );
        assert_eq!(
            pool.circuit_state(),
            CircuitState::Open,
            "streak reaches the threshold"
        );
        assert_eq!(CIRCUIT_FAILURE_THRESHOLD, 3);
        pool.advance(CIRCUIT_OPEN_MS);
        assert_eq!(pool.circuit_state(), CircuitState::HalfOpen);
        let probe = pool.try_acquire(Lane::Playback).expect("probe admitted");
        pool.record_probe_success_for(probe.id);
        assert_eq!(pool.circuit_state(), CircuitState::Closed);
        pool.release(probe, None);
    }

    #[test]
    fn released_connections_park_warm_only_up_to_the_cap() {
        let mut pool = TestPool::new(1);
        for conn in 0..3 {
            let lease = pool.try_acquire(Lane::Playback).expect("free slot");
            pool.release(lease, Some(conn));
        }
        assert_eq!(pool.idle(), 1);
    }
}
