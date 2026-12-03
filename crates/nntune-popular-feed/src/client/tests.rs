use super::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

const SITEWIDE: &str = include_str!("../../tests/fixtures/sitewide_recordings_month.json");
const ARTIST: &str = include_str!("../../tests/fixtures/artist_top_recordings.json");
const DM: &str = "8538e728-ca0b-4321-b7e5-cff6565dd4c0";
const DARK_WAVE: &str = "c4a72fcd-e291-43c8-a546-9ce1764ff31b";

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
    let body = body.as_bytes().to_vec();
    Response {
        status: 200,
        headers,
        body,
    }
}

fn status(code: u16, reset_in: &str) -> Response {
    let headers = vec![("X-RateLimit-Reset-In".into(), reset_in.into())];
    Response {
        status: code,
        headers,
        body: vec![],
    }
}

/// Serves `script` first, then the fixture matching the path.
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
        let fixture = if url.contains("/sitewide/") {
            SITEWIDE
        } else {
            ARTIST
        };
        Ok(ok(fixture, &[]))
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

fn sitewide(net: &Net, cache: &Mem, ranges: &[Range]) -> (Vec<Result<Vec<Entry>, FeedError>>, u32) {
    let mut client = Client::new(net, cache);
    let out = ranges
        .iter()
        .map(|&r| block_on(client.sitewide(r, 10)))
        .collect();
    (out, client.requests_sent())
}

#[test]
fn responses_are_cached_per_blocklist_and_urls_are_exact() {
    let (net, cache) = (Net::default(), Mem::default());
    let blocked = [DARK_WAVE.to_owned()];
    for (genres, sent) in [(&blocked[..], 1), (&blocked[..], 0), (&[][..], 1)] {
        let mut client = Client::new(&net, &cache);
        block_on(client.artist_top(DM, genres)).unwrap();
        assert_eq!(client.requests_sent(), sent);
    }
    let mut client = Client::new(&net, &cache);
    let bad = block_on(client.artist_top("../stats", &[]));
    assert_eq!(
        (bad, client.requests_sent()),
        (Err(FeedError::Malformed), 0)
    );
    let (_, sent) = sitewide(&net, &cache, &[Range::Week, Range::Week]);
    assert_eq!(sent, 1);
    assert_eq!(
        net.urls.borrow()[..],
        [
            format!("{BASE_URL}/1/popularity/top-recordings-for-artist/{DM}"),
            format!("{BASE_URL}/1/popularity/top-recordings-for-artist/{DM}"),
            format!("{BASE_URL}/1/stats/sitewide/recordings?range=week&count=10"),
        ]
    );
}

#[test]
fn spaces_requests_and_backs_off_on_429_and_an_empty_window() {
    let (net, cache) = (Net::default(), Mem::default());
    net.script.borrow_mut().extend([
        status(429, "7"),
        ok(
            SITEWIDE,
            &[
                ("X-RateLimit-Remaining", "0"),
                ("X-RateLimit-Reset-In", "4"),
            ],
        ),
        status(204, "1"),
    ]);
    let (out, sent) = sitewide(&net, &cache, &[Range::Month, Range::Week, Range::Week]);
    assert_eq!(out[0].as_ref().unwrap().len(), 9);
    assert_eq!(out[1], Ok(vec![]), "204 means no statistics yet");
    assert_eq!(out[2], Ok(vec![]), "served from the cache");
    assert_eq!((net.sleeps.borrow().clone(), sent), (vec![7_000, 4_000], 3));
}

#[test]
fn repeated_429_or_a_server_error_fails_the_read() {
    let (net, cache) = (Net::default(), Mem::default());
    net.script
        .borrow_mut()
        .extend([status(429, "1"), status(429, "1"), status(429, "900")]);
    net.script.borrow_mut().push_back(status(503, "1"));
    let (out, sent) = sitewide(&net, &cache, &[Range::Month, Range::Week]);
    assert_eq!(
        out,
        [Err(FeedError::RateLimited), Err(FeedError::Upstream(503))]
    );
    assert_eq!(sent, 4);
    assert_eq!(
        *net.sleeps.borrow(),
        [1_000, 1_000, 60_000],
        "reset is capped at 60 s"
    );
    assert!(cache.0.borrow().is_empty());
}

#[test]
fn the_wait_budget_ends_the_run_before_sleeping_past_it() {
    let (net, cache) = (Net::default(), Mem::default());
    net.script
        .borrow_mut()
        .extend([status(429, "60"), status(429, "60")]);
    let (out, sent) = sitewide(&net, &cache, &[Range::Week]);
    assert_eq!((out, sent), (vec![Err(FeedError::RateLimited)], 2));
    assert_eq!(net.sleeps.borrow().iter().sum::<u64>(), 60_000);
}
