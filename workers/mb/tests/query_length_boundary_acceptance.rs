use nntune_mb::{
    handle_search_paged, Entity, Kind, MbRepo, Recording, RepoError, SearchHit, SuccessCache,
    MAX_PAGE_SIZE,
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
fn exactly_100_chars_reaches_the_repository() {
    let repo = CountingRepo::default();
    let cache = FakeCache::default();
    let q = format!("{}é", "a".repeat(99));
    assert_eq!(q.chars().count(), 100);
    let resp = block_on(handle_search_paged(
        &repo,
        &cache,
        Some("artist".to_string()),
        &q,
        None,
        None,
    ));
    assert_eq!(resp.status, 200, "exactly 100 chars must pass, not 400");
    let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
    assert_eq!(body["q"], q);
    assert_eq!(body["limit"], MAX_PAGE_SIZE as u64);
    assert_eq!(
        *repo.search_calls.borrow(),
        1,
        "100-char query must scan once"
    );
}
