use nntune_mb::{
    handle_search_paged, ApiResponse, Entity, Kind, MbRepo, Recording, RepoError, SearchHit,
    SuccessCache, MAX_PAGE_SIZE,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::task::{Context, Poll, Waker};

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
struct HostileRepo {
    search_calls: RefCell<u32>,
    last_limit: RefCell<u32>,
    last_offset: RefCell<u32>,
}

fn hostile_hits() -> Vec<SearchHit> {
    (0..30)
        .map(|n| SearchHit {
            mbid: format!("123e4567-e89b-12d3-a456-42661417{n:04}"),
            label: format!("Hostile Hit {n:02}"),
            score: 1.0 - (n as f32 / 100.0),
            artist_mbid: None,
            artist_name: None,
        })
        .collect()
}

impl MbRepo for HostileRepo {
    async fn lookup(&self, _kind: Kind, _mbid: &str) -> Result<Option<Entity>, RepoError> {
        Ok(None)
    }

    async fn search(
        &self,
        _kind: Kind,
        _normalized_q: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SearchHit>, RepoError> {
        *self.search_calls.borrow_mut() += 1;
        *self.last_limit.borrow_mut() = limit;
        *self.last_offset.borrow_mut() = offset;
        Ok(hostile_hits())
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

fn parse_body(resp: &ApiResponse) -> serde_json::Value {
    serde_json::from_str(&resp.body).expect("success body is JSON")
}

#[test]
fn hostile_over_return_is_truncated_to_requested_limit() {
    let repo = HostileRepo::default();
    let cache = FakeCache::default();
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "  Hostile   Query ",
        Some(10),
        None,
    ));
    assert_eq!(resp.status, 200);
    let body = parse_body(&resp);
    let results = body["results"].as_array().unwrap();
    assert_eq!(
        results.len(),
        10,
        "hostile 30-hit return must truncate to 10"
    );
    assert_eq!(body["limit"], 10);
    assert_eq!(body["offset"], 0);
    assert_eq!(body["q"], "hostile query");
    assert_eq!(body["type"], "artist");
    let expected: Vec<String> = hostile_hits()[..10]
        .iter()
        .map(|hit| hit.mbid.clone())
        .collect();
    let actual: Vec<String> = results
        .iter()
        .map(|row| row["mbid"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(*repo.last_limit.borrow(), 10);
    assert_eq!(*repo.search_calls.borrow(), 1);
}

#[test]
fn over_limit_clamps_to_max_page_size_despite_hostile_repo() {
    for raw in [26u32, 1000] {
        let repo = HostileRepo::default();
        let cache = FakeCache::default();
        let resp = block_on(handle_search_paged(
            &repo,
            &cache,
            Some("artist".to_string()),
            "hostile query",
            Some(raw),
            None,
        ));
        assert_eq!(resp.status, 200, "raw limit {raw}");
        let body = parse_body(&resp);
        assert_eq!(
            body["results"].as_array().unwrap().len(),
            MAX_PAGE_SIZE,
            "raw limit {raw}"
        );
        assert_eq!(body["limit"], MAX_PAGE_SIZE as u64, "raw limit {raw}");
        assert_eq!(*repo.last_limit.borrow(), MAX_PAGE_SIZE as u32);
    }
}

#[test]
fn bad_query_matrix_is_400_with_stable_codes_and_no_repo_scan() {
    let long_q = "a".repeat(101);
    let cases: Vec<(String, Option<String>, &str, &str)> = vec![
        (
            "x".to_string(),
            Some("artist".to_string()),
            "invalid_request",
            "query too short (min 2 chars)",
        ),
        (
            long_q,
            Some("artist".to_string()),
            "invalid_request",
            "query too long (max 100 chars)",
        ),
        (
            "ok\u{7}query".to_string(),
            Some("artist".to_string()),
            "invalid_request",
            "query contains control characters",
        ),
        (
            "hostile query".to_string(),
            Some("track".to_string()),
            "invalid_request",
            "type must be one of artist|release|recording",
        ),
        (
            String::new(),
            Some("artist".to_string()),
            "MB_SEARCH_EMPTY_QUERY",
            "search query must not be empty",
        ),
        (
            "  \t  ".to_string(),
            Some("release".to_string()),
            "MB_SEARCH_EMPTY_QUERY",
            "search query must not be empty",
        ),
    ];
    for (q, kind, code, message) in cases {
        let repo = HostileRepo::default();
        let cache = FakeCache::default();
        let resp = block_on(handle_search_paged(&repo, &cache, kind, &q, None, None));
        assert_eq!(resp.status, 400, "q={q:?}");
        let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
        assert_eq!(body["code"], code, "q={q:?}");
        assert_eq!(body["message"], message, "q={q:?}");
        assert_eq!(body["retryable"], false, "q={q:?}");
        assert_eq!(resp.cache_ttl, None, "q={q:?}");
        assert_eq!(*repo.search_calls.borrow(), 0, "q={q:?}");
        assert_eq!(*cache.gets.borrow(), 0, "q={q:?}");
        assert_eq!(*cache.puts.borrow(), 0, "q={q:?}");
    }
}

const DOCUMENTED_MAX_SEARCH_OFFSET: u32 = 1_000;

#[test]
fn offset_above_cap_short_circuits_before_cache_and_repo() {
    for offset in [
        DOCUMENTED_MAX_SEARCH_OFFSET + 1,
        10_000,
        1_000_000,
        u32::MAX,
    ] {
        let repo = HostileRepo::default();
        let cache = FakeCache::default();
        let resp = block_on(handle_search_paged(
            &repo,
            &cache,
            Some("artist".to_string()),
            "  Hostile   Query ",
            Some(10),
            Some(offset),
        ));
        assert_eq!(resp.status, 200, "offset {offset}");
        let body = parse_body(&resp);
        assert_eq!(
            body["results"].as_array().unwrap().len(),
            0,
            "offset {offset} above the cap must be an empty page"
        );
        assert_eq!(body["offset"], offset as u64, "offset {offset}");
        assert_eq!(body["limit"], 10, "offset {offset}");
        assert_eq!(body["q"], "hostile query", "offset {offset}");
        assert_eq!(body["type"], "artist", "offset {offset}");
        assert_eq!(
            *repo.search_calls.borrow(),
            0,
            "offset {offset} must never reach the repo (no deep OFFSET scan)"
        );
        assert_eq!(
            *cache.gets.borrow(),
            0,
            "offset {offset} must never read the cache"
        );
        assert_eq!(
            *cache.puts.borrow(),
            0,
            "offset {offset} must never mint a cache key"
        );
        assert!(cache.stored.borrow().is_empty(), "offset {offset}");
    }
}

#[test]
fn offset_at_cap_queries_and_cap_plus_one_short_circuits() {
    let repo = HostileRepo::default();
    let cache = FakeCache::default();
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "hostile query",
        Some(10),
        Some(DOCUMENTED_MAX_SEARCH_OFFSET),
    ));
    assert_eq!(resp.status, 200);
    let body = parse_body(&resp);
    assert_eq!(body["results"].as_array().unwrap().len(), 10);
    assert_eq!(body["offset"], DOCUMENTED_MAX_SEARCH_OFFSET as u64);
    assert_eq!(body["limit"], 10);
    assert_eq!(*repo.search_calls.borrow(), 1);
    assert_eq!(*repo.last_offset.borrow(), DOCUMENTED_MAX_SEARCH_OFFSET);
    assert_eq!(*cache.gets.borrow(), 1);
    assert_eq!(*cache.puts.borrow(), 1);

    let repo = HostileRepo::default();
    let cache = FakeCache::default();
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "hostile query",
        Some(10),
        Some(DOCUMENTED_MAX_SEARCH_OFFSET + 1),
    ));
    assert_eq!(resp.status, 200);
    let body = parse_body(&resp);
    assert_eq!(body["results"].as_array().unwrap().len(), 0);
    assert_eq!(body["offset"], (DOCUMENTED_MAX_SEARCH_OFFSET + 1) as u64);
    assert_eq!(*repo.search_calls.borrow(), 0);
    assert_eq!(*cache.gets.borrow(), 0);
    assert_eq!(*cache.puts.borrow(), 0);
}

#[test]
fn offset_above_cap_does_not_bypass_validation() {
    let repo = HostileRepo::default();
    let cache = FakeCache::default();
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "   ",
        Some(10),
        Some(DOCUMENTED_MAX_SEARCH_OFFSET + 1),
    ));
    assert_eq!(resp.status, 400);
    let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
    assert_eq!(body["code"], "MB_SEARCH_EMPTY_QUERY");
    assert_eq!(*repo.search_calls.borrow(), 0);
    assert_eq!(*cache.gets.borrow(), 0);
    assert_eq!(*cache.puts.borrow(), 0);

    let repo = HostileRepo::default();
    let cache = FakeCache::default();
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "hostile query",
        Some(0),
        Some(DOCUMENTED_MAX_SEARCH_OFFSET + 1),
    ));
    assert_eq!(resp.status, 400);
    let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
    assert_eq!(body["code"], "invalid_request");
    assert_eq!(body["message"], "limit must be 1..=25");
    assert_eq!(*repo.search_calls.borrow(), 0);
    assert_eq!(*cache.gets.borrow(), 0);
    assert_eq!(*cache.puts.borrow(), 0);
}
