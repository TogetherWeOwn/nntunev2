use super::{Entity, Kind, MbRepo, Recording, RepoError, SearchHit, SuccessCache, TrackTitles};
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

const GOLDEN_JSON: &str = include_str!("../testdata/search_pagination_golden.json");

#[derive(serde::Deserialize)]
struct FixtureHit {
    mbid: String,
    label: String,
}

fn golden_hits() -> Vec<SearchHit> {
    let fixture: Vec<FixtureHit> = serde_json::from_str(GOLDEN_JSON).unwrap();
    assert_eq!(fixture.len(), 50, "golden fixture must hold two full pages");
    fixture
        .into_iter()
        .enumerate()
        .map(|(i, row)| SearchHit {
            mbid: row.mbid,
            label: row.label,
            score: 0.99 - (i as f32 * 0.001),
            artist_mbid: None,
            artist_name: None,
        })
        .collect()
}

#[derive(Default)]
struct FakePagedRepo {
    hits: Vec<SearchHit>,
    search_calls: RefCell<u32>,
    last_limit: RefCell<u32>,
    last_offset: RefCell<u32>,
    last_q: RefCell<String>,
}

impl FakePagedRepo {
    fn with_golden() -> Self {
        Self {
            hits: golden_hits(),
            ..Default::default()
        }
    }
}

impl MbRepo for FakePagedRepo {
    async fn lookup(&self, _kind: Kind, _mbid: &str) -> Result<Option<Entity>, RepoError> {
        Ok(None)
    }

    async fn search(
        &self,
        _kind: Kind,
        normalized_q: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SearchHit>, RepoError> {
        *self.search_calls.borrow_mut() += 1;
        *self.last_limit.borrow_mut() = limit;
        *self.last_offset.borrow_mut() = offset;
        *self.last_q.borrow_mut() = normalized_q.to_string();
        let from = (offset as usize).min(self.hits.len());
        let to = from.saturating_add(limit as usize).min(self.hits.len());
        Ok(self.hits[from..to].to_vec())
    }

    async fn release_recordings(
        &self,
        _release_mbid: &str,
        _titles: TrackTitles,
    ) -> Result<Option<Vec<Recording>>, RepoError> {
        Ok(None)
    }
}

#[derive(Default)]
struct FakePagedCache {
    stored: RefCell<std::collections::HashMap<String, String>>,
    puts: RefCell<u32>,
}

impl SuccessCache for FakePagedCache {
    async fn get(&self, key: &str) -> Option<String> {
        self.stored.borrow().get(key).cloned()
    }

    async fn put(&self, key: &str, body: &str, _ttl_s: u32) {
        *self.puts.borrow_mut() += 1;
        self.stored
            .borrow_mut()
            .insert(key.to_string(), body.to_string());
    }
}

fn result_mbids(body: &serde_json::Value) -> Vec<String> {
    body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["mbid"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn empty_query_returns_stable_4xx_code() {
    for (kind, q) in [
        (Some("artist".to_string()), ""),
        (None, ""),
        (Some("track".to_string()), ""),
    ] {
        let repo = FakePagedRepo::with_golden();
        let cache = FakePagedCache::default();
        let resp = block_on(super::handle_search_paged(
            &repo, &cache, kind, q, None, None,
        ));
        assert_eq!(resp.status, 400, "q={q:?}");
        let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
        assert_eq!(body["code"], "MB_SEARCH_EMPTY_QUERY", "q={q:?}");
        assert!(
            body["message"].as_str().is_some_and(|m| !m.is_empty()),
            "q={q:?}"
        );
        assert_eq!(body["retryable"], false, "q={q:?}");
        assert_eq!(resp.cache_ttl, None, "q={q:?}");
        assert_eq!(*repo.search_calls.borrow(), 0, "q={q:?}");
        assert_eq!(*cache.puts.borrow(), 0, "q={q:?}");
    }
}

#[test]
fn golden_pages_one_and_two_are_stable_and_disjoint() {
    let fixture: Vec<FixtureHit> = serde_json::from_str(GOLDEN_JSON).unwrap();
    let page_one_mbids: Vec<String> = fixture[..25].iter().map(|row| row.mbid.clone()).collect();
    let page_two_mbids: Vec<String> = fixture[25..].iter().map(|row| row.mbid.clone()).collect();

    let repo = FakePagedRepo::with_golden();
    let cache = FakePagedCache::default();

    let first = block_on(super::handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "  Golden   Query ",
        None,
        None,
    ));
    assert_eq!(first.status, 200);
    let first_body: serde_json::Value = serde_json::from_str(&first.body).unwrap();
    assert_eq!(first_body["q"], "golden query");
    assert_eq!(first_body["type"], "artist");
    assert_eq!(first_body["limit"], 25);
    assert_eq!(first_body["offset"], 0);
    assert_eq!(result_mbids(&first_body), page_one_mbids);
    assert_eq!(first_body["results"][0]["name"], "Golden Song 001");

    let second = block_on(super::handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "golden query",
        Some(25),
        Some(25),
    ));
    assert_eq!(second.status, 200);
    let second_body: serde_json::Value = serde_json::from_str(&second.body).unwrap();
    assert_eq!(second_body["offset"], 25);
    assert_eq!(result_mbids(&second_body), page_two_mbids);

    let first_set: std::collections::HashSet<&str> =
        page_one_mbids.iter().map(String::as_str).collect();
    assert!(
        page_two_mbids
            .iter()
            .all(|mbid| !first_set.contains(mbid.as_str())),
        "pages 1 and 2 must be disjoint"
    );

    let window = block_on(super::handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "golden query",
        Some(10),
        Some(5),
    ));
    assert_eq!(window.status, 200);
    let window_body: serde_json::Value = serde_json::from_str(&window.body).unwrap();
    let window_mbids = result_mbids(&window_body);
    assert_eq!(window_mbids.len(), 10);
    assert_eq!(
        window_mbids,
        page_one_mbids[5..15].to_vec(),
        "offset window must slice the same order"
    );

    let repeat = block_on(super::handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        "Golden Query",
        None,
        None,
    ));
    assert_eq!(repeat.status, 200);
    let repeat_body: serde_json::Value = serde_json::from_str(&repeat.body).unwrap();
    assert_eq!(result_mbids(&repeat_body), page_one_mbids);
}
