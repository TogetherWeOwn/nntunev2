use nntune_mb::{
    handle_search_paged, Entity, Kind, MbRepo, Recording, RepoError, SearchHit, SuccessCache,
    MAX_PAGE_SIZE, MAX_SEARCH_OFFSET,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::task::{Context, Poll, Waker};

const LIB_RS: &str = include_str!("../src/lib.rs");

fn production_source() -> &'static str {
    LIB_RS
        .split_once("#[cfg(test)]")
        .expect("test module must exist")
        .0
}

fn fn_body(source: &str, signature: &str) -> String {
    let rest = source
        .split_once(signature)
        .unwrap_or_else(|| panic!("{signature} must exist"))
        .1;
    let mut depth = 0i32;
    let mut end = rest.len();
    for (i, ch) in rest.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = i;
                    break;
                }
            }
            _ => {}
        }
    }
    rest[..end].to_string()
}

fn squashed(source: &str) -> String {
    source.chars().filter(|c| !c.is_whitespace()).collect()
}

#[test]
fn edge_hit_keys_its_get_through_the_canonical_url() {
    let source = production_source();
    let body = fn_body(source, "async fn edge_hit(");
    assert!(
        body.contains("canonical_edge_url"),
        "edge_hit must key its Cache API get through canonical_edge_url, \
         not the raw request URL; body was:\n{body}"
    );
    assert!(
        squashed(&body).contains("Cache::default().get("),
        "edge_hit must still read the edge Cache API; body was:\n{body}"
    );
}

#[test]
fn serve_keys_its_put_through_the_canonical_url() {
    let source = production_source();
    let body = fn_body(source, "async fn serve(");
    assert!(
        body.contains("canonical_edge_url"),
        "serve must key its Cache API put through canonical_edge_url, \
         not the raw request URL; body was:\n{body}"
    );
    assert!(
        squashed(&body).contains("Cache::default().put("),
        "serve must still write the edge Cache API; body was:\n{body}"
    );
    assert!(
        squashed(&body).contains("cache_ttl.is_some()"),
        "serve must keep storing successes only; body was:\n{body}"
    );
}

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut future = std::pin::pin!(future);
    for _ in 0..100 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
    panic!("test future did not complete");
}

#[derive(Default)]
struct CountingRepo {
    search_calls: RefCell<u32>,
}

impl MbRepo for CountingRepo {
    async fn lookup(&self, _kind: Kind, _mbid: &str) -> Result<Option<Entity>, RepoError> {
        Ok(None)
    }

    async fn search(
        &self,
        _kind: Kind,
        _normalized_q: &str,
        _limit: u32,
        _offset: u32,
    ) -> Result<Vec<SearchHit>, RepoError> {
        *self.search_calls.borrow_mut() += 1;
        Ok(Vec::new())
    }

    async fn release_recordings(
        &self,
        _release_mbid: &str,
        _titles: nntune_mb::TrackTitles,
    ) -> Result<Option<Vec<Recording>>, RepoError> {
        Ok(None)
    }
}

#[derive(Default)]
struct FakeCache {
    stored: RefCell<HashMap<String, String>>,
    gets: RefCell<u32>,
    puts: RefCell<u32>,
}

impl SuccessCache for FakeCache {
    async fn get(&self, key: &str) -> Option<String> {
        *self.gets.borrow_mut() += 1;
        self.stored.borrow().get(key).cloned()
    }

    async fn put(&self, key: &str, body: &str, _ttl_s: u32) {
        *self.puts.borrow_mut() += 1;
        self.stored
            .borrow_mut()
            .insert(key.to_string(), body.to_string());
    }
}

#[test]
fn handler_echoes_the_coordinates_the_canonical_url_encodes() {
    type EchoCase = (
        &'static str,
        Option<u32>,
        Option<u32>,
        &'static str,
        u64,
        u64,
    );
    let cases: Vec<EchoCase> = vec![
        ("  Blue   Monday ", None, None, "blue monday", 25, 0),
        ("BLUE MONDAY", Some(1000), Some(0), "blue monday", 25, 0),
        ("Blue Monday", Some(10), Some(20), "blue monday", 10, 20),
        (
            "blue monday",
            Some(10),
            Some(MAX_SEARCH_OFFSET),
            "blue monday",
            10,
            1_000,
        ),
        ("Café München", None, None, "café münchen", 25, 0),
    ];
    assert_eq!(MAX_PAGE_SIZE, 25, "cases pin the documented page size");
    assert_eq!(MAX_SEARCH_OFFSET, 1_000, "cases pin the documented cap");
    for (raw_q, raw_limit, raw_offset, q, limit, offset) in cases {
        let repo = CountingRepo::default();
        let cache = FakeCache::default();
        let resp = block_on(handle_search_paged(
            &repo,
            &cache,
            Some("artist".to_string()),
            raw_q,
            raw_limit,
            raw_offset,
        ));
        assert_eq!(resp.status, 200, "q={raw_q:?}");
        let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
        assert_eq!(body["q"], q, "q={raw_q:?}");
        assert_eq!(body["limit"], limit, "q={raw_q:?} limit={raw_limit:?}");
        assert_eq!(body["offset"], offset, "q={raw_q:?} offset={raw_offset:?}");
        assert_eq!(body["type"], "artist");
        assert_eq!(*cache.puts.borrow(), 1, "q={raw_q:?}");
        assert_eq!(cache.stored.borrow().len(), 1, "q={raw_q:?}");
    }
}

#[test]
fn unserved_set_matches_the_handlers_reject_and_short_circuit_sets() {
    let long_q = "a".repeat(101);
    let reject: Vec<(String, Option<String>, Option<u32>)> = vec![
        (String::new(), Some("artist".to_string()), None),
        ("  ".to_string(), Some("artist".to_string()), None),
        ("x".to_string(), Some("artist".to_string()), None),
        (long_q, Some("artist".to_string()), None),
        ("ok\u{7}query".to_string(), Some("artist".to_string()), None),
        ("blue monday".to_string(), None, None),
        ("blue monday".to_string(), Some("track".to_string()), None),
        ("blue monday".to_string(), Some("ARTIST".to_string()), None),
        (
            "blue monday".to_string(),
            Some("artist".to_string()),
            Some(0),
        ),
    ];
    for (raw_q, raw_type, raw_limit) in reject {
        let repo = CountingRepo::default();
        let cache = FakeCache::default();
        let resp = block_on(handle_search_paged(
            &repo,
            &cache,
            raw_type.clone(),
            &raw_q,
            raw_limit,
            None,
        ));
        assert_eq!(resp.status, 400, "q={raw_q:?} type={raw_type:?}");
        assert_eq!(resp.cache_ttl, None, "q={raw_q:?}");
        assert_eq!(*repo.search_calls.borrow(), 0, "q={raw_q:?}");
        assert_eq!(*cache.gets.borrow(), 0, "q={raw_q:?}");
        assert_eq!(*cache.puts.borrow(), 0, "q={raw_q:?}");
    }

    let repo = CountingRepo::default();
    let cache = FakeCache::default();
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "blue monday",
        Some(10),
        Some(MAX_SEARCH_OFFSET + 1),
    ));
    assert_eq!(resp.status, 200);
    let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
    assert_eq!(body["results"].as_array().unwrap().len(), 0);
    assert_eq!(body["offset"], (MAX_SEARCH_OFFSET + 1) as u64);
    assert_eq!(*repo.search_calls.borrow(), 0);
    assert_eq!(*cache.gets.borrow(), 0);
    assert_eq!(*cache.puts.borrow(), 0);
}
