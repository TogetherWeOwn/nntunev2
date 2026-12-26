use nntune_mb::{
    handle_release_recordings, handle_search_paged, ApiResponse, Entity, Kind, MbRepo, Recording,
    RepoError, SearchHit, SuccessCache,
};
use std::cell::RefCell;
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

const RELEASE_MBID: &str = "123e4567-e89b-12d3-a456-426614174000";
const RELEASE_MBID_UPPER: &str = "123E4567-E89B-12D3-A456-426614174000";
const OTHER_MBID: &str = "123e4567-e89b-12d3-a456-426614179999";
const HIT_MBID: &str = "123e4567-e89b-12d3-a456-426614174001";

const SEARCH_TTL: u32 = 300;
const RECORDINGS_TTL: u32 = 86_400;
const RECORDINGS_CAP: usize = 1000;

#[derive(Clone)]
enum SearchOutcome {
    Hits(Vec<SearchHit>),
}

#[derive(Clone)]
enum RecordingsOutcome {
    Some(Vec<Recording>),
    Missing,
}

struct FakeRepo {
    search_outcome: SearchOutcome,
    recordings_outcome: RecordingsOutcome,
    search_calls: RefCell<u32>,
    recordings_calls: RefCell<u32>,
    last_search: RefCell<Option<(Kind, String, u32, u32)>>,
    last_recordings_mbid: RefCell<Option<String>>,
}

impl FakeRepo {
    fn search_returning(hits: Vec<SearchHit>) -> Self {
        Self {
            search_outcome: SearchOutcome::Hits(hits),
            recordings_outcome: RecordingsOutcome::Missing,
            search_calls: RefCell::new(0),
            recordings_calls: RefCell::new(0),
            last_search: RefCell::new(None),
            last_recordings_mbid: RefCell::new(None),
        }
    }

    fn recordings_returning(outcome: RecordingsOutcome) -> Self {
        Self {
            search_outcome: SearchOutcome::Hits(vec![]),
            recordings_outcome: outcome,
            search_calls: RefCell::new(0),
            recordings_calls: RefCell::new(0),
            last_search: RefCell::new(None),
            last_recordings_mbid: RefCell::new(None),
        }
    }
}

impl MbRepo for FakeRepo {
    async fn lookup(&self, _kind: Kind, _mbid: &str) -> Result<Option<Entity>, RepoError> {
        Ok(None)
    }

    async fn search(
        &self,
        kind: Kind,
        normalized_q: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SearchHit>, RepoError> {
        *self.search_calls.borrow_mut() += 1;
        *self.last_search.borrow_mut() = Some((kind, normalized_q.to_string(), limit, offset));
        match &self.search_outcome {
            SearchOutcome::Hits(hits) => Ok(hits.clone()),
        }
    }

    async fn release_recordings(
        &self,
        release_mbid: &str,
        _titles: nntune_mb::TrackTitles,
    ) -> Result<Option<Vec<Recording>>, RepoError> {
        *self.recordings_calls.borrow_mut() += 1;
        *self.last_recordings_mbid.borrow_mut() = Some(release_mbid.to_string());
        match &self.recordings_outcome {
            RecordingsOutcome::Some(rows) => Ok(Some(rows.clone())),
            RecordingsOutcome::Missing => Ok(None),
        }
    }
}

struct SeededCache {
    seed: Option<String>,
    gets: RefCell<u32>,
    puts: RefCell<Vec<(String, String, u32)>>,
}

impl SeededCache {
    fn seeded(body: String) -> Self {
        Self {
            seed: Some(body),
            gets: RefCell::new(0),
            puts: RefCell::new(Vec::new()),
        }
    }
}

impl SuccessCache for SeededCache {
    async fn get(&self, _key: &str) -> Option<String> {
        *self.gets.borrow_mut() += 1;
        self.seed.clone()
    }

    async fn put(&self, key: &str, body: &str, ttl_s: u32) {
        self.puts
            .borrow_mut()
            .push((key.to_string(), body.to_string(), ttl_s));
    }
}

fn fresh_search_hits() -> Vec<SearchHit> {
    vec![SearchHit {
        mbid: HIT_MBID.to_string(),
        label: "Fresh Artist".to_string(),
        score: 0.9,
        artist_mbid: None,
        artist_name: None,
    }]
}

fn artist_hit_json() -> serde_json::Value {
    serde_json::json!({
        "mbid": HIT_MBID,
        "name": "Cached Artist",
        "score": 0.8,
    })
}

fn cached_search(
    q: &str,
    kind: &str,
    limit: u32,
    offset: u32,
    results: serde_json::Value,
) -> String {
    serde_json::json!({
        "q": q,
        "type": kind,
        "limit": limit,
        "offset": offset,
        "results": results,
    })
    .to_string()
}

fn fresh_recordings() -> Vec<Recording> {
    vec![Recording {
        mbid: HIT_MBID.to_string(),
        release_mbid: Some(RELEASE_MBID.to_string()),
        title: "Fresh Track".to_string(),
        track_no: Some(1),
        duration_ms: Some(180_000),
        medium_no: Some(1),
    }]
}

fn recording_json() -> serde_json::Value {
    serde_json::json!({
        "mbid": HIT_MBID,
        "release_mbid": RELEASE_MBID,
        "title": "Cached Track",
        "track_no": 1,
        "duration_ms": 180000,
        "medium_no": 1,
    })
}

fn cached_recordings(release_mbid: &str, recordings: serde_json::Value) -> String {
    serde_json::json!({
        "release_mbid": release_mbid,
        "recordings": recordings,
    })
    .to_string()
}

fn valid_cached_recordings() -> String {
    cached_recordings(RELEASE_MBID, serde_json::json!([recording_json()]))
}

fn parse_body(resp: &ApiResponse) -> serde_json::Value {
    serde_json::from_str(&resp.body).expect("response body is JSON")
}

fn assert_search_hit(resp: &ApiResponse, seed: &str, repo: &FakeRepo, cache: &SeededCache) {
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, seed, "valid cached body is served verbatim");
    assert_eq!(resp.cache_ttl, Some(SEARCH_TTL));
    assert_eq!(*cache.gets.borrow(), 1);
    assert_eq!(
        *repo.search_calls.borrow(),
        0,
        "valid hit must not read repo"
    );
    assert_eq!(
        cache.puts.borrow().len(),
        0,
        "valid hit must not rewrite cache"
    );
}

fn assert_recordings_hit(resp: &ApiResponse, seed: &str, repo: &FakeRepo, cache: &SeededCache) {
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, seed, "valid cached body is served verbatim");
    assert_eq!(resp.cache_ttl, Some(RECORDINGS_TTL));
    assert_eq!(*cache.gets.borrow(), 1);
    assert_eq!(
        *repo.recordings_calls.borrow(),
        0,
        "valid hit must not read repo"
    );
    assert_eq!(
        cache.puts.borrow().len(),
        0,
        "valid hit must not rewrite cache"
    );
}

fn assert_search_miss_recovered(
    resp: &ApiResponse,
    seed: &str,
    repo: &FakeRepo,
    cache: &SeededCache,
) {
    assert_eq!(resp.status, 200);
    assert_ne!(resp.body, seed, "corrupt cached body must not be served");
    assert_eq!(resp.cache_ttl, Some(SEARCH_TTL));
    assert_eq!(
        *repo.search_calls.borrow(),
        1,
        "miss must read the repo once"
    );
    let puts = cache.puts.borrow();
    assert_eq!(puts.len(), 1, "healthy success replaces the corrupt body");
    assert_eq!(puts[0].1, resp.body, "put body is the fresh served body");
    assert_eq!(puts[0].2, SEARCH_TTL);
    let body = parse_body(resp);
    assert_eq!(body["results"][0]["name"], "Fresh Artist");
}

fn assert_recordings_miss_recovered(
    resp: &ApiResponse,
    seed: &str,
    repo: &FakeRepo,
    cache: &SeededCache,
) {
    assert_eq!(resp.status, 200);
    assert_ne!(resp.body, seed, "corrupt cached body must not be served");
    assert_eq!(resp.cache_ttl, Some(RECORDINGS_TTL));
    assert_eq!(
        *repo.recordings_calls.borrow(),
        1,
        "miss must read the repo once"
    );
    let puts = cache.puts.borrow();
    assert_eq!(puts.len(), 1, "healthy success replaces the corrupt body");
    assert_eq!(puts[0].1, resp.body, "put body is the fresh served body");
    assert_eq!(puts[0].2, RECORDINGS_TTL);
    let body = parse_body(resp);
    assert_eq!(body["release_mbid"], RELEASE_MBID);
    assert_eq!(body["recordings"][0]["title"], "Fresh Track");
}

fn run_search(seed: String, repo: &FakeRepo, cache: &SeededCache) -> ApiResponse {
    let _ = &seed;
    block_on(handle_search_paged(
        repo,
        cache,
        Some("artist".to_string()),
        "blue monday",
        Some(10),
        Some(20),
    ))
}

fn assert_search_seeds_are_misses(seeds: Vec<(&str, String)>) {
    for (label, seed) in seeds {
        let repo = FakeRepo::search_returning(fresh_search_hits());
        let cache = SeededCache::seeded(seed.clone());
        let resp = run_search(seed.clone(), &repo, &cache);
        assert_eq!(*cache.gets.borrow(), 1, "{label}");
        assert_search_miss_recovered(&resp, &seed, &repo, &cache);
        assert_eq!(
            *repo.last_search.borrow(),
            Some((Kind::Artist, "blue monday".to_string(), 10, 20)),
            "{label}"
        );
    }
}

fn assert_recordings_seeds_are_misses(seeds: Vec<(&str, String)>) {
    for (label, seed) in seeds {
        let repo = FakeRepo::recordings_returning(RecordingsOutcome::Some(fresh_recordings()));
        let cache = SeededCache::seeded(seed.clone());
        let resp = block_on(handle_release_recordings(&repo, &cache, RELEASE_MBID));
        assert_eq!(*cache.gets.borrow(), 1, "{label}");
        assert_recordings_miss_recovered(&resp, &seed, &repo, &cache);
        assert_eq!(
            *repo.last_recordings_mbid.borrow(),
            Some(RELEASE_MBID.to_string()),
            "{label}"
        );
    }
}

#[test]
fn cached_search_matching_normalized_query_and_clamped_limit_is_a_hit() {
    let seed = cached_search(
        "blue monday",
        "artist",
        25,
        0,
        serde_json::json!([artist_hit_json()]),
    );
    let repo = FakeRepo::search_returning(fresh_search_hits());
    let cache = SeededCache::seeded(seed.clone());
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "  Blue   MONDAY ",
        Some(1000),
        None,
    ));
    assert_search_hit(&resp, &seed, &repo, &cache);
}

#[test]
fn malformed_cached_search_json_is_a_miss() {
    assert_search_seeds_are_misses(vec![
        ("not json", "not json{".to_string()),
        ("empty body", String::new()),
        ("json array", "[]".to_string()),
        ("json string", "\"blue monday\"".to_string()),
        ("json null", "null".to_string()),
    ]);
}

#[test]
fn cached_search_with_wrong_identity_is_a_miss() {
    let hit = serde_json::json!([artist_hit_json()]);
    assert_search_seeds_are_misses(vec![
        (
            "wrong q",
            cached_search("other query", "artist", 10, 20, hit.clone()),
        ),
        (
            "unnormalized q",
            cached_search("Blue Monday", "artist", 10, 20, hit.clone()),
        ),
        (
            "wrong type",
            cached_search("blue monday", "release", 10, 20, hit.clone()),
        ),
        (
            "wrong limit",
            cached_search("blue monday", "artist", 25, 20, hit.clone()),
        ),
        (
            "wrong offset",
            cached_search("blue monday", "artist", 10, 0, hit.clone()),
        ),
        (
            "missing q",
            serde_json::json!({"type": "artist", "limit": 10, "offset": 20, "results": hit})
                .to_string(),
        ),
    ]);
}

#[test]
fn cached_search_with_invalid_schema_is_a_miss() {
    assert_search_seeds_are_misses(vec![
        (
            "limit as string",
            serde_json::json!({
                "q": "blue monday", "type": "artist",
                "limit": "10", "offset": 20,
                "results": [artist_hit_json()],
            })
            .to_string(),
        ),
        (
            "missing results",
            serde_json::json!({
                "q": "blue monday", "type": "artist", "limit": 10, "offset": 20,
            })
            .to_string(),
        ),
        (
            "results not an array",
            cached_search(
                "blue monday",
                "artist",
                10,
                20,
                serde_json::json!({"mbid": HIT_MBID}),
            ),
        ),
        (
            "result entry not an object",
            cached_search(
                "blue monday",
                "artist",
                10,
                20,
                serde_json::json!(["Cached Artist"]),
            ),
        ),
        (
            "result missing mbid",
            cached_search(
                "blue monday",
                "artist",
                10,
                20,
                serde_json::json!([{"name": "Cached Artist", "score": 0.8}]),
            ),
        ),
        (
            "result mbid not a uuid",
            cached_search(
                "blue monday",
                "artist",
                10,
                20,
                serde_json::json!([{"mbid": "not-a-uuid", "name": "Cached Artist", "score": 0.8}]),
            ),
        ),
        (
            "result missing label",
            cached_search(
                "blue monday",
                "artist",
                10,
                20,
                serde_json::json!([{"mbid": HIT_MBID, "score": 0.8}]),
            ),
        ),
        (
            "result score not numeric",
            cached_search(
                "blue monday",
                "artist",
                10,
                20,
                serde_json::json!([{"mbid": HIT_MBID, "name": "Cached Artist", "score": "high"}]),
            ),
        ),
    ]);
}

#[test]
fn cached_search_over_effective_limit_is_a_miss() {
    let results = serde_json::Value::Array((0..11).map(|_| artist_hit_json()).collect());
    assert_search_seeds_are_misses(vec![(
        "11 results cached for limit 10",
        cached_search("blue monday", "artist", 10, 20, results),
    )]);
}

#[test]
fn cached_release_search_hit_without_title_is_a_miss() {
    let seed = cached_search(
        "blue monday",
        "release",
        10,
        0,
        serde_json::json!([{
            "mbid": HIT_MBID,
            "name": "Wrong Label Key",
            "score": 0.8,
            "artist_mbid": null,
            "artist_name": null,
        }]),
    );
    let repo = FakeRepo::search_returning(vec![SearchHit {
        mbid: HIT_MBID.to_string(),
        label: "Fresh Release".to_string(),
        score: 0.9,
        artist_mbid: None,
        artist_name: None,
    }]);
    let cache = SeededCache::seeded(seed.clone());
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("release".to_string()),
        "blue monday",
        Some(10),
        Some(0),
    ));
    assert_eq!(resp.status, 200);
    assert_ne!(resp.body, seed);
    assert_eq!(*repo.search_calls.borrow(), 1);
    assert_eq!(cache.puts.borrow().len(), 1);
    assert_eq!(parse_body(&resp)["results"][0]["title"], "Fresh Release");
}

#[test]
fn cached_recordings_match_release_mbid_case_insensitively() {
    let seed = valid_cached_recordings();
    let repo = FakeRepo::recordings_returning(RecordingsOutcome::Some(fresh_recordings()));
    let cache = SeededCache::seeded(seed.clone());
    let resp = block_on(handle_release_recordings(&repo, &cache, RELEASE_MBID_UPPER));
    assert_recordings_hit(&resp, &seed, &repo, &cache);

    let seed = cached_recordings(RELEASE_MBID_UPPER, serde_json::json!([recording_json()]));
    let repo = FakeRepo::recordings_returning(RecordingsOutcome::Some(fresh_recordings()));
    let cache = SeededCache::seeded(seed.clone());
    let resp = block_on(handle_release_recordings(&repo, &cache, RELEASE_MBID));
    assert_recordings_hit(&resp, &seed, &repo, &cache);
}

#[test]
fn cached_recordings_with_wrong_identity_is_a_miss() {
    let rows = serde_json::json!([recording_json()]);
    assert_recordings_seeds_are_misses(vec![
        ("other release", cached_recordings(OTHER_MBID, rows.clone())),
        (
            "missing release_mbid",
            serde_json::json!({"recordings": rows}).to_string(),
        ),
        (
            "release_mbid not a string",
            serde_json::json!({"release_mbid": 42, "recordings": []}).to_string(),
        ),
    ]);
}

#[test]
fn cached_recordings_with_invalid_schema_is_a_miss() {
    assert_recordings_seeds_are_misses(vec![
        (
            "missing recordings",
            serde_json::json!({"release_mbid": RELEASE_MBID}).to_string(),
        ),
        (
            "recordings not an array",
            cached_recordings(RELEASE_MBID, serde_json::json!({"mbid": HIT_MBID})),
        ),
        (
            "recording entry not an object",
            cached_recordings(RELEASE_MBID, serde_json::json!(["Cached Track"])),
        ),
        (
            "recording missing mbid",
            cached_recordings(
                RELEASE_MBID,
                serde_json::json!([{
                    "release_mbid": RELEASE_MBID,
                    "title": "Cached Track",
                    "track_no": 1, "duration_ms": 1, "medium_no": 1,
                }]),
            ),
        ),
        (
            "recording mbid not a uuid",
            cached_recordings(
                RELEASE_MBID,
                serde_json::json!([{
                    "mbid": "not-a-uuid", "release_mbid": RELEASE_MBID,
                    "title": "Cached Track",
                    "track_no": 1, "duration_ms": 1, "medium_no": 1,
                }]),
            ),
        ),
        (
            "recording missing title",
            cached_recordings(
                RELEASE_MBID,
                serde_json::json!([{
                    "mbid": HIT_MBID, "release_mbid": RELEASE_MBID,
                    "track_no": 1, "duration_ms": 1, "medium_no": 1,
                }]),
            ),
        ),
        (
            "recording optional field wrong type",
            cached_recordings(
                RELEASE_MBID,
                serde_json::json!([{
                    "mbid": HIT_MBID, "release_mbid": RELEASE_MBID,
                    "title": "Cached Track",
                    "track_no": "one", "duration_ms": 1, "medium_no": 1,
                }]),
            ),
        ),
    ]);
}

#[test]
fn cached_recordings_over_row_cap_is_a_miss() {
    let rows = serde_json::Value::Array((0..=RECORDINGS_CAP).map(|_| recording_json()).collect());
    assert_recordings_seeds_are_misses(vec![(
        "1001 recordings cached over the 1000-row cap",
        cached_recordings(RELEASE_MBID, rows),
    )]);
}

#[test]
fn malformed_cached_recordings_with_missing_release_is_uncached_404() {
    let seed = "not json{".to_string();
    let repo = FakeRepo::recordings_returning(RecordingsOutcome::Missing);
    let cache = SeededCache::seeded(seed.clone());
    let resp = block_on(handle_release_recordings(&repo, &cache, RELEASE_MBID));
    assert_eq!(resp.status, 404);
    assert_ne!(
        resp.body, seed,
        "corrupt body must not be promoted to a success"
    );
    assert_eq!(resp.cache_ttl, None);
    assert_eq!(*repo.recordings_calls.borrow(), 1);
    assert_eq!(
        cache.puts.borrow().len(),
        0,
        "404 must not refresh the corrupt cached success"
    );
    assert_eq!(parse_body(&resp)["code"], "not_found");
}
