//! Fixtures are ListenBrainz responses recorded on 2026-12-03, trimmed to
//! the fields the parser reads (tag text dropped; genre MBIDs kept).

use super::client::{Cache, Response, Transport, USER_AGENT};
use super::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};

const SITEWIDE: &str = include_str!("../tests/fixtures/sitewide_recordings_month.json");
const ARTIST: &str = include_str!("../tests/fixtures/artist_top_recordings.json");
const DM: &str = "8538e728-ca0b-4321-b7e5-cff6565dd4c0";
const BTS: &str = "0d79fe8e-ba27-4859-bb8c-2f255f346853";
const SWIM: &str = "6f33dc05-cdc0-4a2f-8039-e8fed082eec6";
const NORMAL: &str = "98faaa53-eb11-4a49-9b69-33262055efb7";
const HAEGEUM: &str = "079a54bb-1a59-4e40-8456-7695b644d059";
const ARIRANG: &str = "bfa4553e-fa39-44b2-b17e-14f2875d352f";
const DARK_WAVE: &str = "c4a72fcd-e291-43c8-a546-9ce1764ff31b";
const NOW: i64 = 1_796_256_000 + 3_600;

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match f.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => panic!("fakes never pend"),
    }
}

fn ok(body: &str, headers: &[(&str, &str)]) -> Response {
    let headers = headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    Response {
        status: 200,
        headers,
        body: body.as_bytes().to_vec(),
    }
}

fn status(code: u16, reset_in: &str) -> Response {
    Response {
        status: code,
        headers: vec![("X-RateLimit-Reset-In".into(), reset_in.into())],
        body: vec![],
    }
}

#[derive(Default)]
struct Net {
    script: RefCell<VecDeque<Response>>,
    urls: RefCell<Vec<String>>,
    sleeps: RefCell<Vec<u64>>,
}

impl Transport for Net {
    async fn get(&self, url: &str, user_agent: &str) -> Result<Response, FeedError> {
        assert_eq!(user_agent, USER_AGENT);
        self.urls.borrow_mut().push(url.to_owned());
        if let Some(r) = self.script.borrow_mut().pop_front() {
            return Ok(r);
        }
        Ok(ok(
            if url.contains("/sitewide/") {
                SITEWIDE
            } else {
                ARTIST
            },
            &[],
        ))
    }
    async fn sleep_ms(&self, ms: u64) {
        self.sleeps.borrow_mut().push(ms);
    }
}

#[derive(Default)]
struct Mem(RefCell<HashMap<String, String>>);

impl Cache for Mem {
    async fn get(&self, key: &str) -> Option<String> {
        self.0.borrow().get(key).cloned()
    }
    async fn put(&self, key: &str, value: &str, _ttl: u32) {
        self.0.borrow_mut().insert(key.into(), value.into());
    }
}

#[derive(Default)]
struct Store {
    catalogue: HashSet<String>,
    requested: HashSet<Target>,
    used_today: u32,
    enqueued: RefCell<Vec<Target>>,
}

impl FeedStore for Store {
    async fn in_catalogue(&self, recording: &str) -> Result<bool, FeedError> {
        Ok(self.catalogue.contains(recording))
    }
    async fn already_requested(&self, target: &Target) -> Result<bool, FeedError> {
        Ok(self.requested.contains(target))
    }
    async fn library_artists(&self, limit: u32, _offset: u64) -> Result<Vec<String>, FeedError> {
        Ok(vec![DM.to_owned()]
            .into_iter()
            .take(limit as usize)
            .collect())
    }
    async fn auto_enqueued_since(&self, since: i64) -> Result<u32, FeedError> {
        assert_eq!(since % 86_400, 0);
        Ok(self.used_today)
    }
    async fn enqueue(&self, target: &Target) -> Result<bool, FeedError> {
        self.enqueued.borrow_mut().push(target.clone());
        Ok(true)
    }
}

fn on(sources: &[FeedSource]) -> FeedSettings {
    FeedSettings {
        enabled: true,
        sources: sources.to_vec(),
        ..FeedSettings::default()
    }
}

fn rec(m: &str) -> Target {
    Target::Recording(m.into())
}

fn planned(r: &Report) -> Vec<Target> {
    r.planned.iter().map(|p| p.target.clone()).collect()
}

#[test]
fn defaults_are_dormant_and_validated() {
    let s = FeedSettings::default();
    assert!(!s.enabled && !s.full_album);
    assert_eq!((s.daily_cap, s.validate()), (25, Ok(())));
    let bad = FeedSettings {
        blocked_artists: vec!["BTS".into()],
        ..s.clone()
    };
    assert_eq!(bad.validate(), Err("blocked_artists"));
    let dup = FeedSettings {
        sources: vec![FeedSource::SitewideWeek; 2],
        ..s
    };
    assert_eq!(dup.validate(), Err("sources"));
}

#[test]
fn live_run_while_off_touches_nothing() {
    let (net, cache, store) = (Net::default(), Mem::default(), Store::default());
    let s = FeedSettings::default();
    let r = block_on(run(&s, &net, &cache, &store, Mode::Live, NOW)).unwrap();
    assert_eq!(r, Report::default());
    assert!(net.urls.borrow().is_empty() && store.enqueued.borrow().is_empty());
}

#[test]
fn dry_run_while_off_lists_without_enqueueing() {
    let (net, cache) = (Net::default(), Mem::default());
    let store = Store {
        catalogue: [SWIM.to_owned()].into(),
        requested: [rec(NORMAL)].into(),
        ..Store::default()
    };
    let s = FeedSettings {
        enabled: false,
        tracks_per_run: 3,
        ..on(&[FeedSource::SitewideMonth])
    };
    let r = block_on(run(&s, &net, &cache, &store, Mode::DryRun, NOW)).unwrap();
    assert_eq!(planned(&r)[0], rec(HAEGEUM));
    assert_eq!(r.planned.len(), 3);
    assert_eq!((r.skips.in_catalogue, r.skips.already_requested), (1, 1));
    assert_eq!(r.skips.duplicate, 2, "SWIM and NORMAL each appear twice");
    assert!(store.enqueued.borrow().is_empty());
    assert_eq!(
        net.urls.borrow()[0],
        "https://api.listenbrainz.org/1/stats/sitewide/recordings?range=month&count=12"
    );
}

#[test]
fn live_run_enqueues_up_to_the_daily_cap_and_honours_the_artist_blocklist() {
    let (net, cache) = (Net::default(), Mem::default());
    let store = Store {
        used_today: 23,
        ..Store::default()
    };
    let s = FeedSettings {
        blocked_artists: vec![BTS.into()],
        ..on(&[FeedSource::SitewideMonth])
    };
    let r = block_on(run(&s, &net, &cache, &store, Mode::Live, NOW)).unwrap();
    assert_eq!(r.budget, 2);
    assert_eq!(
        *store.enqueued.borrow(),
        [rec(HAEGEUM)],
        "only one non-BTS entry has an MBID"
    );
    assert_eq!(r.skips.blocked_artist, 8);
}

#[test]
fn full_album_requests_each_release_once() {
    let (net, cache, store) = (Net::default(), Mem::default(), Store::default());
    let s = FeedSettings {
        full_album: true,
        ..on(&[FeedSource::SitewideMonth])
    };
    let r = block_on(run(&s, &net, &cache, &store, Mode::DryRun, NOW)).unwrap();
    let releases: Vec<_> = planned(&r);
    assert_eq!(releases[0], Target::Release(ARIRANG.into()));
    assert_eq!(releases.len(), 3, "ARIRANG, D-DAY and one more release");
}

#[test]
fn library_artists_are_cached_between_runs() {
    let (net, cache, store) = (Net::default(), Mem::default(), Store::default());
    let s = FeedSettings {
        blocked_genres: vec![DARK_WAVE.into()],
        ..on(&[FeedSource::LibraryArtists])
    };
    let first = block_on(run(&s, &net, &cache, &store, Mode::DryRun, NOW)).unwrap();
    let second = block_on(run(&s, &net, &cache, &store, Mode::DryRun, NOW)).unwrap();
    assert_eq!(first.planned, second.planned);
    assert_eq!((first.requests_sent, second.requests_sent), (1, 0));
    assert!(!planned(&first).contains(&rec("8caee4aa-bc6e-454d-b8ab-16695a398c75")));
    assert!(net.urls.borrow()[0].ends_with(&format!("/top-recordings-for-artist/{DM}")));
}

#[test]
fn repeated_429_ends_fetching_for_the_run() {
    let (net, cache, store) = (Net::default(), Mem::default(), Store::default());
    net.script
        .borrow_mut()
        .extend([status(429, "1"), status(429, "1"), status(429, "1")]);
    let s = on(&[FeedSource::SitewideMonth, FeedSource::SitewideWeek]);
    let r = block_on(run(&s, &net, &cache, &store, Mode::Live, NOW)).unwrap();
    assert_eq!(
        r.source_errors,
        [(FeedSource::SitewideMonth, FeedError::RateLimited)]
    );
    assert!(r.planned.is_empty() && store.enqueued.borrow().is_empty());
    assert_eq!(net.urls.borrow().len(), 3);
}
