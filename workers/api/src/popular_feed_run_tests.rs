use super::*;
use crate::request_fulfilment::fixtures::block_on;
use crate::request_fulfilment::memory::MemoryStore;
use crate::request_fulfilment::{
    enqueue_request, FulfilmentSettings, MemoryDeps, Origin, Requester, Target, TargetKind,
};
use nntune_music_source::{MbEvidence, SourceTrack};
use nntune_popular_feed::matching::Credit;
use nntune_popular_feed::plan::{Candidate, Skip};
use nntune_popular_feed::settings::Source;
use nntune_popular_feed::{Entry, FeedError};
use std::cell::Cell;

const RECS: [&str; 5] = [
    "a1111111-1111-4111-8111-11111111111a",
    "b2222222-2222-4222-8222-22222222222b",
    "c3333333-3333-4333-8333-33333333333c",
    "d4444444-4444-4444-8444-44444444444d",
    "e5555555-5555-4555-8555-55555555555e",
];
const ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const BLOCKED: &str = "f27ec8db-af05-4f36-916e-3d57f91ecf5e";
const DAY: i64 = CAP_WINDOW_SECS;

fn target(mbid: &str) -> Target {
    let (kind, mbid) = (TargetKind::Recording, mbid.into());
    Target { kind, mbid }
}

fn deps() -> MemoryDeps {
    MemoryDeps {
        settings: FulfilmentSettings {
            enabled: true,
            ..FulfilmentSettings::default()
        },
        // Behind every run start, so each job is dated at its run's `now`.
        clock: std::cell::RefCell::new(vec![0]),
        ..MemoryDeps::default()
    }
}

fn settings(tracks_per_run: u32, daily_cap: u32) -> Settings {
    Settings {
        enabled: true,
        tracks_per_run,
        daily_cap,
        blocked_artists: vec![BLOCKED.into()],
        ..Settings::default()
    }
}

/// One chart listing `RECS` in order, each with its recording MBID.
fn charts() -> Vec<Chart> {
    let entry = |(i, mbid): (usize, &&str)| Entry {
        position: i as u32 + 1,
        artist: "Artist".into(),
        title: format!("Song {i}"),
        recording_mbid: Some(mbid.to_string()),
        ..Entry::default()
    };
    let entries = RECS.iter().enumerate().map(entry).collect();
    vec![Chart {
        source: Source::ChartApi,
        country: None,
        entries,
    }]
}

/// Skips a chart recording the queue already holds, as the runtime
/// history does.
struct Queued<'a>(&'a MemoryStore);

impl History for Queued<'_> {
    async fn check(&self, c: &Candidate) -> Result<Option<Skip>, FeedError> {
        let Some(mbid) = &c.entry.recording_mbid else {
            return Ok(None);
        };
        let held = self.0.has_job_for_target(&target(mbid)).await;
        Ok(held.map_err(|_| FeedError::Store)?.then_some(Skip::Queued))
    }
}

/// Every recording is canonical and credits `ARTIST`, except those in
/// `blocked` (also `BLOCKED`), `missing` (unknown to the mirror) and
/// `failing` (a mirror error).
#[derive(Default)]
struct Fake {
    blocked: Vec<&'static str>,
    missing: Vec<&'static str>,
    failing: Vec<&'static str>,
    reads: Cell<u32>,
}

impl Mirror for Fake {
    async fn recording(&self, mbid: &str) -> Result<Option<Credit>, FeedError> {
        self.reads.set(self.reads.get() + 1);
        if self.failing.contains(&mbid) {
            return Err(FeedError::Store);
        }
        let mut artist_mbids = vec![ARTIST.to_owned()];
        if self.blocked.contains(&mbid) {
            artist_mbids.push(BLOCKED.into());
        }
        let credit = Credit {
            recording_mbid: mbid.into(),
            artist_mbids,
        };
        Ok((!self.missing.contains(&mbid)).then_some(credit))
    }
    async fn evidence(&self, _: &SourceTrack) -> Result<MbEvidence, FeedError> {
        Ok(MbEvidence::default())
    }
}

fn try_run(d: &MemoryDeps, s: &Settings, m: &Fake, now: i64) -> Result<Option<FeedRun>, RunError> {
    block_on(run_feed(d, s, charts(), &Queued(&d.store), m, now))
}

fn run(d: &MemoryDeps, s: &Settings, m: &Fake, now: i64) -> Option<FeedRun> {
    try_run(d, s, m, now).unwrap()
}

fn queued(r: &Option<FeedRun>) -> Vec<String> {
    r.as_ref().unwrap().enqueue.queued.clone()
}

fn id(mbid: &str) -> String {
    format!("auto-popular.recording.{mbid}")
}

#[test]
fn repeated_runs_never_pass_the_daily_cap() {
    let (d, s, m) = (deps(), settings(2, 3), Fake::default());
    assert_eq!(queued(&run(&d, &s, &m, 1_000)), [id(RECS[0]), id(RECS[1])]);

    let second = run(&d, &s, &m, 2_000).unwrap();
    assert_eq!((second.created_before, second.budget), (2, 1));
    assert_eq!(second.enqueue.queued, [id(RECS[2])]);

    let third = run(&d, &s, &m, 3_000).unwrap();
    let want = FeedRun {
        created_before: 3,
        ..FeedRun::default()
    };
    assert_eq!(third, want, "a spent cap plans and reads nothing");

    // A day after the first run, only its two jobs have left the window.
    let next_day = run(&d, &s, &m, 1_000 + DAY).unwrap();
    assert_eq!((next_day.created_before, next_day.budget), (1, 2));
    assert_eq!(next_day.enqueue.queued, [id(RECS[3]), id(RECS[4])]);
}

#[test]
fn a_slow_run_dates_its_jobs_at_admission() {
    let (d, s, m) = (deps(), settings(2, 2), Fake::default());
    // The run starts at 0 and admits its jobs at 30 s and 60 s.
    *d.clock.borrow_mut() = vec![60, 30];
    assert_eq!(queued(&run(&d, &s, &m, 0)), [id(RECS[0]), id(RECS[1])]);
    assert_eq!(d.store.job(&id(RECS[1])).unwrap().created_at, 60);

    // A day after the first admission, only the second job still counts.
    *d.clock.borrow_mut() = vec![DAY as u64 + 31];
    let next = run(&d, &s, &m, DAY + 30).unwrap();
    assert_eq!((next.created_before, next.budget), (1, 1));
    assert_eq!(next.enqueue.queued, [id(RECS[2])]);
}

#[test]
fn without_a_trusted_clock_nothing_is_queued() {
    for clock in [vec![], vec![u64::MAX]] {
        let (d, m) = (deps(), Fake::default());
        *d.clock.borrow_mut() = clock;
        let out = try_run(&d, &settings(3, 25), &m, 0);
        assert_eq!(out, Err(RunError::NoClock));
        assert!(d.store.job(&id(RECS[0])).is_none());
    }
}

#[test]
fn a_human_join_still_counts_against_the_cap() {
    let (d, s, m) = (deps(), settings(5, 2), Fake::default());
    assert_eq!(queued(&run(&d, &s, &m, 0)), [id(RECS[0]), id(RECS[1])]);
    let target = Target {
        kind: TargetKind::Recording,
        mbid: RECS[1].into(),
    };
    block_on(enqueue_request(
        &d,
        "req-1",
        target,
        Requester::SuperAdmin,
        1,
    ))
    .unwrap();
    assert_eq!(d.store.job(&id(RECS[1])).unwrap().origin, Origin::Human);

    let again = run(&d, &s, &m, 10).unwrap();
    assert_eq!((again.created_before, again.budget), (2, 0));
    assert!(again.enqueue.queued.is_empty());
}

#[test]
fn blocked_credits_and_unknown_recordings_are_not_queued() {
    let d = deps();
    let m = Fake {
        blocked: vec![RECS[1]],
        missing: vec![RECS[2]],
        ..Fake::default()
    };
    let out = run(&d, &settings(3, 25), &m, 0).unwrap();
    assert_eq!((out.picked, out.blocked, out.review), (3, 1, 1));
    assert_eq!(out.enqueue.queued, [id(RECS[0])]);
    assert!(d.store.job(&id(RECS[1])).is_none());
}

#[test]
fn a_mirror_error_stops_the_run_before_anything_is_queued() {
    let d = deps();
    // The first pick resolves; the second lookup fails.
    let m = Fake {
        failing: vec![RECS[1]],
        ..Fake::default()
    };
    let out = try_run(&d, &settings(3, 25), &m, 0);
    assert_eq!(out, Err(RunError::Feed(FeedError::Store)));
    assert_eq!(m.reads.get(), 2);
    assert!(d.store.job(&id(RECS[0])).is_none(), "earlier match queued");
}

#[test]
fn nothing_runs_while_the_feed_or_fulfilment_is_off() {
    let m = Fake::default();
    let off = Settings {
        enabled: false,
        ..settings(3, 25)
    };
    assert_eq!(run(&deps(), &off, &m, 0), None);

    let mut d = deps();
    d.settings.enabled = false;
    assert_eq!(run(&d, &settings(3, 25), &m, 0), None);
    assert_eq!(m.reads.get(), 0);
    assert!(d.store.job(&id(RECS[0])).is_none());
}

/// A lease fake that refuses while it is held and logs each call with
/// the cap counts and inserts `store` had seen by then.
#[derive(Default)]
struct Lease<'a> {
    held: std::cell::RefCell<Option<(String, i64)>>,
    log: std::cell::RefCell<Vec<String>>,
    store: Option<&'a MemoryStore>,
}

impl Lease<'_> {
    fn note(&self, call: String) {
        let seen = self.store.map(|s| s.calls.borrow().join(" "));
        let seen = seen.unwrap_or_default();
        self.log.borrow_mut().push(format!("{call} after [{seen}]"));
    }
}

impl RunLock for Lease<'_> {
    async fn acquire(&self, holder: &str, now: i64, until: i64) -> Result<bool, StoreError> {
        self.note(format!("acquire {holder} {now}..{until}"));
        let mut held = self.held.borrow_mut();
        if held.as_ref().is_some_and(|(_, end)| *end > now) {
            return Ok(false);
        }
        *held = Some((holder.into(), until));
        Ok(true)
    }
    async fn release(&self, holder: &str) -> Result<(), StoreError> {
        self.note(format!("release {holder}"));
        let mut held = self.held.borrow_mut();
        if held.as_ref().is_some_and(|(h, _)| h == holder) {
            *held = None;
        }
        Ok(())
    }
}

/// History that fails the run unless `lease` is held while it plans.
struct WhileHeld<'a>(&'a Lease<'a>, Queued<'a>);

impl History for WhileHeld<'_> {
    async fn check(&self, c: &Candidate) -> Result<Option<Skip>, FeedError> {
        assert!(self.0.held.borrow().is_some(), "planned without the lease");
        self.1.check(c).await
    }
}

fn scheduled(d: &MemoryDeps, lease: &Lease<'_>, m: &Fake) -> Result<Scheduled, RunError> {
    let history = WhileHeld(lease, Queued(&d.store));
    let s = settings(2, 25);
    block_on(run_scheduled(d, lease, "run-1", &s, charts(), &history, m))
}

#[test]
fn a_scheduled_run_starts_at_the_trusted_clock_and_holds_the_lease_throughout() {
    let (mut d, m) = (deps(), Fake::default());
    d.clock = std::cell::RefCell::new(vec![7_000]);
    let lease = Lease {
        store: Some(&d.store),
        ..Lease::default()
    };
    let Ok(Scheduled::Ran(run)) = scheduled(&d, &lease, &m) else {
        panic!("did not run");
    };
    assert_eq!(run.enqueue.queued, [id(RECS[0]), id(RECS[1])]);
    assert_eq!(d.store.job(&id(RECS[0])).unwrap().created_at, 7_000);
    let end = 7_000 + RUN_LEASE_SECS;
    // The cap count and both inserts fall strictly inside the lease.
    let acquire = format!("acquire run-1 7000..{end} after []");
    let want = [acquire, "release run-1 after [count insert insert]".into()];
    assert_eq!(*lease.log.borrow(), want);
    assert!(lease.held.borrow().is_none());
}

#[test]
fn a_held_lease_or_missing_clock_stops_the_run_and_errors_release_it() {
    let (mut d, lease, m) = (deps(), Lease::default(), Fake::default());
    d.settings.enabled = false;
    assert_eq!(scheduled(&d, &lease, &m), Ok(Scheduled::Off));
    assert!(lease.log.borrow().is_empty(), "acquired while off");
    d.settings.enabled = true;
    *lease.held.borrow_mut() = Some(("other".into(), 1));
    assert_eq!(scheduled(&d, &lease, &m), Ok(Scheduled::Busy));
    assert_eq!((m.reads.get(), lease.log.borrow().len()), (0, 1));
    assert!(d.store.job(&id(RECS[0])).is_none());

    // Lapsed: taken. A mirror error still gives the lease back.
    let failing = Fake {
        failing: vec![RECS[0]],
        ..Fake::default()
    };
    d.clock = std::cell::RefCell::new(vec![5]);
    let out = scheduled(&d, &lease, &failing);
    assert_eq!(out, Err(RunError::Feed(FeedError::Store)));
    assert!(lease.held.borrow().is_none());

    d.clock = std::cell::RefCell::new(vec![]);
    assert_eq!(scheduled(&d, &lease, &m), Err(RunError::NoClock));
    assert_eq!(lease.log.borrow().len(), 3);
}

#[test]
fn the_cron_is_armed_only_by_its_exact_flag() {
    let armed = ["1", "0", "true", " 1", ""].map(|f| cron_armed(Some(f)));
    assert_eq!(armed, [true, false, false, false, false]);
    assert!(!cron_armed(None));
}
