use super::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match f.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => panic!("fakes never pend"),
    }
}

type Headers = Vec<(String, String)>;

fn owned(headers: &[(&str, &str)]) -> Headers {
    headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn reply(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Response {
    let (headers, body) = (owned(headers), body.to_vec());
    Response {
        status,
        headers,
        body,
    }
}

/// Serves `script` in order, then `200 []`; records requests and sleeps.
#[derive(Default)]
struct Net {
    script: RefCell<VecDeque<Response>>,
    sent: RefCell<Vec<(String, Headers)>>,
    sleeps: RefCell<Vec<u64>>,
}

impl Net {
    fn with(script: Vec<Response>) -> Self {
        Self {
            script: RefCell::new(script.into()),
            ..Self::default()
        }
    }
}

impl Transport for Net {
    async fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<Response, FeedError> {
        self.sent
            .borrow_mut()
            .push((url.to_owned(), owned(headers)));
        Ok(self
            .script
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| reply(200, &[], b"[]")))
    }
    async fn sleep_ms(&self, ms: u64) {
        self.sleeps.borrow_mut().push(ms);
    }
}

#[derive(Default)]
struct Mem(RefCell<HashMap<String, (String, u32)>>);

impl Cache for Mem {
    async fn get(&self, key: &str) -> Option<String> {
        self.0.borrow().get(key).map(|(v, _)| v.clone())
    }
    async fn put(&self, key: &str, value: &str, ttl: u32) {
        self.0.borrow_mut().insert(key.into(), (value.into(), ttl));
    }
}

fn numbers(body: &[u8]) -> Result<Vec<u32>, FeedError> {
    serde_json::from_slice(body).map_err(|_| FeedError::Malformed)
}

const URL: &str = "https://charts.test/top";

fn request<'a>(key: &'a str, auth: Option<&'a Secret>) -> Request<'a> {
    Request {
        url: URL,
        cache_key: key,
        ttl_secs: 3600,
        auth,
    }
}

/// Fetches each key in turn with a fresh client.
fn run(net: &Net, cache: &Mem, policy: Policy, keys: &[&str]) -> Vec<Result<Vec<u32>, FeedError>> {
    let mut fetcher = Fetcher::new(net, cache, policy);
    let get = |k: &&str| block_on(fetcher.get(&request(k, None), numbers));
    keys.iter().map(get).collect()
}

#[test]
fn spaces_requests_sends_a_generic_user_agent_and_caches_parsed_values() {
    let (net, cache) = (Net::with(vec![reply(200, &[], b"[7]")]), Mem::default());
    let out = run(&net, &cache, Policy::DEFAULT, &["a", "a", "b"]);
    assert_eq!(out, [Ok(vec![7]), Ok(vec![7]), Ok(vec![])]);
    assert_eq!(*net.sleeps.borrow(), [1_000]);
    let sent = (URL.to_string(), owned(&[("User-Agent", USER_AGENT)]));
    assert_eq!(*net.sent.borrow(), [sent.clone(), sent]);
    assert_eq!(cache.0.borrow()["pf:v1:a"], ("[7]".to_string(), 3600));
    // An unreadable entry is a miss.
    block_on(cache.put("pf:v1:a", "{", 1));
    assert_eq!(run(&net, &cache, Policy::DEFAULT, &["a"]), [Ok(vec![])]);
}

#[test]
fn caches_empty_results_but_not_errors() {
    let big = vec![b' '; MAX_BODY + 1];
    let mut fits = vec![b' '; MAX_BODY - 2];
    fits.splice(0..0, *b"[]");
    let net = Net::with(vec![
        reply(500, &[], b""),
        reply(200, &[], b"{"),
        reply(200, &[], &big),
        reply(200, &[], &fits),
        reply(404, &[], b"x"),
        reply(204, &[], b""),
    ]);
    let (cache, keys) = (Mem::default(), ["a", "b", "c", "d", "e", "f"]);
    let out = run(&net, &cache, Policy::DEFAULT, &keys);
    let bad = [
        Err(FeedError::Upstream(500)),
        Err(FeedError::Malformed),
        Err(FeedError::Malformed),
    ];
    assert_eq!(out[..3], bad);
    assert_eq!(out[3..], [Ok(vec![]), Ok(vec![]), Ok(vec![])]);
    let mut keys: Vec<_> = cache.0.borrow().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, ["pf:v1:d", "pf:v1:e", "pf:v1:f"]);
}

const RESET: &str = "X-RateLimit-Reset-In";

#[test]
fn retries_after_the_server_window_then_keeps_honouring_it() {
    let net = Net::with(vec![
        reply(429, &[("Retry-After", " 5 ")], b""),
        reply(503, &[("x-ratelimit-reset-in", "3600")], b""),
        reply(200, &[("X-RateLimit-Remaining", "0"), (RESET, "7")], b"[1]"),
        reply(200, &[("X-RateLimit-Remaining", "1"), (RESET, "9")], b"[2]"),
    ]);
    let out = run(&net, &Mem::default(), Policy::DEFAULT, &["a", "b", "c"]);
    assert_eq!(out, [Ok(vec![1]), Ok(vec![2]), Ok(vec![])]);
    // Capped at 60 s; a pending window replaces the shorter spacing.
    assert_eq!(*net.sleeps.borrow(), [5_000, 60_000, 7_000, 1_000]);

    // A date is not parsed; the third limited reply gives up.
    let date = [("Retry-After", "Fri, 01 Jan 2027 00:00:00 GMT")];
    let net = Net::with((0..3).map(|_| reply(429, &date, b"")).collect());
    let out = run(&net, &Mem::default(), Policy::DEFAULT, &["a"]);
    assert_eq!(out, [Err(FeedError::RateLimited)]);
    assert_eq!(*net.sleeps.borrow(), [10_000, 10_000]);
}

#[test]
fn stops_before_exceeding_the_wait_budget() {
    let policy = Policy {
        spacing_ms: 400,
        wait_budget_ms: 800,
    };
    let net = Net::default();
    let out = run(&net, &Mem::default(), policy, &["a", "b", "c", "d"]);
    assert_eq!(out[..3], [Ok(vec![]), Ok(vec![]), Ok(vec![])]);
    assert_eq!(out[3], Err(FeedError::RateLimited));
    assert_eq!(*net.sleeps.borrow(), [400, 400]);
}

#[test]
fn sends_a_valid_token_and_never_prints_it() {
    for bad in ["", "  ", "a b", "a\r\nX-Evil: 1", "a\u{7f}"] {
        assert!(Secret::token(bad).is_none(), "{bad:?}");
    }
    let secret = Secret::token(" s3cret-value ").unwrap();
    assert_eq!(format!("{secret:?}"), "Secret(..)");
    let (net, cache) = (Net::default(), Mem::default());
    let mut fetcher = Fetcher::new(&net, &cache, Policy::DEFAULT);
    block_on(fetcher.get(&request("a", Some(&secret)), numbers)).unwrap();
    let sent = net.sent.borrow();
    assert_eq!(
        sent[0].1[1],
        ("Authorization".into(), "Token s3cret-value".into())
    );
}
