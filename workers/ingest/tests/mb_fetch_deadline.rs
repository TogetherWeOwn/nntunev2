use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::stream::{self, Stream};
use futures_util::StreamExt;
use nntune_ingest::matching::MatchFailure;
use nntune_ingest::queue_consumer::{collect_mb_body, MbFetchFailure};
use nntune_ingest::retry::{JobError, ERR_MATCH_FAILED};

fn no_deadline() -> std::future::Pending<()> {
    std::future::pending()
}

fn expired_deadline() -> std::future::Ready<()> {
    std::future::ready(())
}

type ChunkStream = Pin<Box<dyn Stream<Item = Result<Vec<u8>, ()>>>>;

fn body_of(chunks: Vec<Result<Vec<u8>, ()>>) -> ChunkStream {
    Box::pin(stream::iter(chunks))
}

fn hanging_body() -> ChunkStream {
    Box::pin(stream::pending())
}

struct FiresAfterPolls {
    remaining: u32,
}

impl Future for FiresAfterPolls {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.remaining == 0 {
            return Poll::Ready(());
        }
        self.remaining -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

struct StallingBody {
    stall_polls: u32,
    chunk: Option<Vec<u8>>,
}

impl Stream for StallingBody {
    type Item = Result<Vec<u8>, ()>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.stall_polls > 0 {
            self.stall_polls -= 1;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        Poll::Ready(self.chunk.take().map(Ok))
    }
}

#[tokio::test]
async fn hanging_body_aborts_at_the_deadline() {
    let result = collect_mb_body(hanging_body(), 64 * 1024, expired_deadline()).await;
    assert_eq!(
        result,
        Err(MbFetchFailure::Deadline),
        "a stalled body must abort at the deadline, not pend forever"
    );
}

#[tokio::test]
async fn trickling_body_aborts_without_a_partial_body() {
    let body: ChunkStream =
        Box::pin(stream::iter(vec![Ok(b"{\"partial\":".to_vec())]).chain(stream::pending()));
    let result = collect_mb_body(body, 64 * 1024, expired_deadline()).await;
    assert_eq!(
        result,
        Err(MbFetchFailure::Deadline),
        "a trickle-then-hang body aborts whole, never a partial body"
    );
}

#[tokio::test]
async fn abort_waits_for_the_deadline_not_the_first_stall() {
    let body = StallingBody {
        stall_polls: 3,
        chunk: Some(b"complete".to_vec()),
    };
    let result = collect_mb_body(Box::pin(body), 64, FiresAfterPolls { remaining: 50 }).await;
    assert_eq!(
        result.as_deref(),
        Ok("complete"),
        "a body that completes before the deadline must succeed"
    );

    let body = StallingBody {
        stall_polls: 50,
        chunk: Some(b"too late".to_vec()),
    };
    let result = collect_mb_body(Box::pin(body), 64, FiresAfterPolls { remaining: 3 }).await;
    assert_eq!(
        result,
        Err(MbFetchFailure::Deadline),
        "a body still incomplete when the deadline fires must abort"
    );
}

#[test]
fn every_failure_classifies_transient_never_permanent() {
    for failure in [
        MbFetchFailure::Deadline,
        MbFetchFailure::Oversize,
        MbFetchFailure::NonUtf8,
        MbFetchFailure::Transport,
    ] {
        assert_eq!(
            failure.match_failure(),
            MatchFailure::Transient,
            "{failure:?} must stay retryable, never Permanent"
        );
    }
    let err = JobError::transient(ERR_MATCH_FAILED, "musicbrainz lookup unavailable");
    assert_eq!(err.code, "match_failed");
    assert!(err.transient, "an aborted MB fetch must stay retryable");
    assert!(!err.made_progress, "an aborted fetch advances nothing");
}

#[tokio::test]
async fn oversize_is_unchanged_exact_fit_admitted() {
    let exact = body_of(vec![Ok(vec![b'x'; 5]), Ok(vec![b'y'; 3])]);
    assert_eq!(
        collect_mb_body(exact, 8, no_deadline()).await.as_deref(),
        Ok("xxxxxyyy")
    );
    let crossing = body_of(vec![Ok(vec![b'x'; 5]), Ok(vec![b'y'; 4])]);
    assert_eq!(
        collect_mb_body(crossing, 8, no_deadline()).await,
        Err(MbFetchFailure::Oversize)
    );
    let huge = body_of(vec![Ok(vec![b'x'; 9])]);
    assert_eq!(
        collect_mb_body(huge, 8, no_deadline()).await,
        Err(MbFetchFailure::Oversize)
    );
}

#[tokio::test]
async fn non_utf8_is_unchanged_and_split_sequences_decode() {
    let invalid = body_of(vec![Ok(vec![0xff, 0xfe])]);
    assert_eq!(
        collect_mb_body(invalid, 64, no_deadline()).await,
        Err(MbFetchFailure::NonUtf8)
    );
    let split = body_of(vec![Ok(vec![0xc3]), Ok(vec![0xa9])]);
    assert_eq!(
        collect_mb_body(split, 64, no_deadline()).await.as_deref(),
        Ok("é")
    );
}

#[tokio::test]
async fn transport_chunk_error_is_unchanged() {
    let body = body_of(vec![Ok(b"partial".to_vec()), Err(())]);
    assert_eq!(
        collect_mb_body(body, 64, no_deadline()).await,
        Err(MbFetchFailure::Transport),
        "a mid-body transport error fails whole, never a partial body"
    );
}

fn production_source() -> &'static str {
    let source = include_str!("../src/queue_consumer.rs");
    source
        .split_once("#[cfg(test)]")
        .expect("test module must exist")
        .0
}

fn fn_body(source: &str, name: &str, next: &str) -> String {
    let after = source
        .split_once(name)
        .unwrap_or_else(|| panic!("{name} must exist"))
        .1;
    after
        .split_once(next)
        .unwrap_or_else(|| panic!("{next} must bound {name}"))
        .0
        .to_string()
}

#[test]
fn production_fetch_arms_the_deadline_before_fetching() {
    let fetcher = fn_body(
        production_source(),
        "async fn fetch_mb_body",
        "async fn fetch_release_match",
    );
    assert!(
        fetcher.contains("Result<(u16, String), ()>"),
        "fetch_mb_body keeps its Result<(u16, String), ()> shape so both callers' classification is untouched"
    );
    assert!(
        fetcher.contains("MB_FETCH_DEADLINE_MS"),
        "fetch_mb_body must arm its deadline from the named MB_FETCH_DEADLINE_MS constant"
    );
    assert!(
        fetcher.contains("collect_mb_body("),
        "fetch_mb_body must drain through collect_mb_body (the seam proven above), not a second inline loop"
    );
    let armed_at = fetcher
        .find("MB_FETCH_DEADLINE_MS")
        .expect("deadline constant must appear in fetch_mb_body");
    let fetch_at = fetcher
        .find("fetcher.fetch(")
        .expect("fetch_mb_body must still fetch through the MB_API binding");
    assert!(
        armed_at < fetch_at,
        "the deadline must be armed before fetcher.fetch(...) so slow headers count against the same total"
    );
    assert!(
        fetcher.contains("if bytes.len() + chunk.len() > max_bytes {"),
        "the cap predicate must stay in the fetch_mb_body..fetch_release_match span (collect_mb_body lives there)"
    );
    assert!(
        fetcher.contains("return Err(());"),
        "the fail-closed Err(()) exit must stay in the fetch_mb_body..fetch_release_match span"
    );
}

#[test]
fn production_callers_keep_the_transient_mapping() {
    let source = production_source();
    let search = fn_body(
        source,
        "async fn fetch_release_match",
        "async fn fetch_release_recordings",
    );
    assert!(
        search.contains(".map_err(|()| unavailable("),
        "the search route must keep mapping a failed (now also aborted) fetch to the transient `unavailable` error"
    );
    let recordings = fn_body(
        source,
        "async fn fetch_release_recordings",
        "async fn resolve_library_write",
    );
    assert!(
        recordings.contains("MatchFailure::Transient"),
        "the recordings route must keep classifying a failed (now also aborted) fetch as Transient"
    );
}
