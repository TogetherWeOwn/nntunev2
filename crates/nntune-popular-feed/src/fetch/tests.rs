use super::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let std::task::Poll::Ready(v) = std::future::Future::poll(std::pin::pin!(f), &mut cx) else {
        panic!("fakes never pend")
    };
    v
}

type Headers = Vec<(String, String)>;

fn owned(headers: &[(&str, &str)]) -> Headers {
    headers.iter().map(|&(k, v)| (k.into(), v.into())).collect()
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
        let sent = (url.to_owned(), owned(headers));
        self.sent.borrow_mut().push(sent);
        let next = self.script.borrow_mut().pop_front();
        Ok(next.unwrap_or_else(|| reply(200, &[], b"[]")))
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

fn request<'a>(variant: &'a str, auth: Option<&'a Secret>) -> Request<'a> {
    let (url, ttl_secs) = (URL, 3600);
    Request {
        url,
        variant,
        ttl_secs,
        auth,
    }
}

fn key(variant: &str) -> String {
    format!("pf:v1:{}:{URL}{variant}", URL.len())
}

/// Fetches each variant in turn with a fresh client.
fn run(net: &Net, cache: &Mem, policy: Policy, keys: &[&str]) -> Vec<Result<Vec<u32>, FeedError>> {
    let mut fetcher = Fetcher::new(net, cache, policy);
    let get = |k: &&str| block_on(fetcher.get(&request(k, None), numbers));
    keys.iter().map(get).collect()
}

#[test]
fn spaces_requests_and_caches_only_parsed_values() {
    let (net, cache) = (Net::with(vec![reply(200, &[], b"[7]")]), Mem::default());
    let out = run(&net, &cache, Policy::DEFAULT, &["a", "a", "b"]);
    assert_eq!(out, [Ok(vec![7]), Ok(vec![7]), Ok(vec![])]);
    assert_eq!(*net.sleeps.borrow(), [1_000]);
    let sent = (URL.to_string(), owned(&[("User-Agent", USER_AGENT)]));
    assert_eq!(*net.sent.borrow(), [sent.clone(), sent]);
    assert_eq!(cache.0.borrow()[&key("a")], ("[7]".to_string(), 3600));
    // An unreadable entry is a miss.
    block_on(cache.put(&key("a"), "{", 1));
    assert_eq!(run(&net, &cache, Policy::DEFAULT, &["a"]), [Ok(vec![])]);

    // Only what the parser keeps is cached: never a tag.
    let id = "8538e728-ca0b-4321-b7e5-cff6565dd4c0";
    let row = format!(r#"[{{"recording_mbid":"{id}","tags":[{{"genre_mbid":"{id}"}}]}}]"#);
    net.script
        .borrow_mut()
        .push_back(reply(200, &[], row.as_bytes()));
    let mut fetcher = Fetcher::new(&net, &cache, Policy::DEFAULT);
    let parse = |b: &[u8]| crate::listenbrainz::parse_artist_top(b, &[]);
    let rows = block_on(fetcher.get(&request("lb", None), parse));
    assert_eq!(rows.map(|r| r.len()), Ok(1));
    assert!(!cache.0.borrow()[&key("lb")].0.contains("genre"));
    // Empty results are cached; errors and oversized bodies are not.
    let mut fits = vec![b' '; MAX_BODY - 2];
    fits.splice(0..0, *b"[]");
    let big = [&fits[..], b" "].concat();
    let bodies: [&[u8]; 6] = [b"", b"{", &big, &fits, b"x", b""];
    let replies = [500, 200, 200, 200, 404, 204].into_iter().zip(bodies);
    let net = Net::with(replies.map(|(s, b)| reply(s, &[], b)).collect());
    let (cache, keys) = (Mem::default(), ["a", "b", "c", "d", "e", "f"]);
    let out = run(&net, &cache, Policy::DEFAULT, &keys);
    let (upstream, malformed) = (Err(FeedError::Upstream(500)), Err(FeedError::Malformed));
    assert_eq!(out[..3], [upstream, malformed.clone(), malformed]);
    assert_eq!(out[3..], [Ok(vec![]), Ok(vec![]), Ok(vec![])]);
    let cached = keys
        .into_iter()
        .filter(|k| cache.0.borrow().contains_key(&key(k)));
    assert_eq!(cached.collect::<String>(), "def");
}

const RESET: &str = "X-RateLimit-Reset-In";

#[test]
fn honours_server_windows_and_the_wait_budget() {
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

    // The budget stops waits before they start.
    let policy = Policy {
        spacing_ms: 400,
        wait_budget_ms: 800,
    };
    let net = Net::default();
    let out = run(&net, &Mem::default(), policy, &["a", "b", "c", "d"]);
    assert_eq!(out[..3], [Ok(vec![]), Ok(vec![]), Ok(vec![])]);
    assert_eq!(out[3], Err(FeedError::RateLimited));
    assert_eq!(*net.sleeps.borrow(), [400, 400]);

    let huge = Policy {
        spacing_ms: 1 << 63,
        wait_budget_ms: u64::MAX,
    };
    let out = run(&Net::default(), &Mem::default(), huge, &["a", "b", "c"]);
    assert_eq!(out[2], Err(FeedError::RateLimited));

    // A window too long for the budget still holds for later requests.
    let net = Net::with(vec![reply(429, &[("Retry-After", "10")], b"")]);
    let out = run(&net, &Mem::default(), policy, &["a", "b"]);
    assert_eq!(out, vec![Err(FeedError::RateLimited); 2]);
    assert_eq!((net.sent.borrow().len(), net.sleeps.borrow().len()), (1, 0));
}

#[test]
fn sends_a_valid_token_only_to_its_origin_and_never_prints_it() {
    let bad = [("http://a", "t"), ("https://", "t"), ("https://a/b", "t")];
    for (origin, raw) in [&bad[..], &[("https://u@a", "t"), ("https://a", "a\r\nb")]].concat() {
        assert!(Secret::token(origin, raw).is_none(), "{origin} {raw:?}");
    }
    let secret = Secret::token("https://charts.test", " s3cret ").unwrap();
    let other = Secret::token("https://charts.tes", "t");
    let (net, cache) = (Net::default(), Mem::default());
    assert_eq!(format!("{secret:?}"), "Secret(..)");
    let mut fetcher = Fetcher::new(&net, &cache, Policy::DEFAULT);
    block_on(fetcher.get(&request("a", Some(&secret)), numbers)).unwrap();
    // Checked before the cache, so a warm entry doesn't bypass it.
    let out = block_on(fetcher.get(&request("a", other.as_ref()), numbers));
    assert_eq!(
        (out, net.sent.borrow().len()),
        (Err(FeedError::Malformed), 1)
    );
    let auth = &owned(&[("Authorization", "Token s3cret")])[0];
    assert_eq!(&net.sent.borrow()[0].1[1], auth);
}
