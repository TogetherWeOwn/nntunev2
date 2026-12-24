use std::cell::Cell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use futures_util::stream::{self, Stream};
use futures_util::StreamExt;
use nntune_repair::contract::{
    push_chunk_capped, repair_unavailable_fault, settle_do_reply, try_run_round, ApiFault,
    MAX_RESULT_BYTES,
};

fn drive<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let waker = futures_util::task::noop_waker();
    let mut cx = Context::from_waker(&waker);
    for _ in 0..100_000 {
        if let Poll::Ready(out) = future.as_mut().poll(&mut cx) {
            return out;
        }
    }
    panic!("future did not settle within 100_000 polls: local settlement is the contract");
}

fn no_deadline() -> std::future::Pending<()> {
    std::future::pending()
}

fn expired_deadline() -> std::future::Ready<()> {
    std::future::ready(())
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

struct DropProbeDeadline {
    dropped: Rc<Cell<bool>>,
    fire: bool,
}

impl Future for DropProbeDeadline {
    type Output = ();

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
        if self.fire {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl Drop for DropProbeDeadline {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

type ChunkStream = Pin<Box<dyn Stream<Item = Result<Vec<u8>, ()>>>>;
type FetchOut = Result<(u16, ChunkStream), ()>;

fn body_of(chunks: Vec<Result<Vec<u8>, ()>>) -> ChunkStream {
    Box::pin(stream::iter(chunks))
}

fn ready_fetch(status: u16, chunks: Vec<Result<Vec<u8>, ()>>) -> std::future::Ready<FetchOut> {
    std::future::ready(Ok((status, body_of(chunks))))
}

fn hanging_fetch() -> std::future::Pending<FetchOut> {
    std::future::pending()
}

struct DribblingBody {
    stall_polls: u32,
    stall_left: u32,
    chunks: VecDeque<Vec<u8>>,
}

impl DribblingBody {
    fn new(stall_polls: u32, chunks: Vec<Vec<u8>>) -> Self {
        Self {
            stall_polls,
            stall_left: stall_polls,
            chunks: chunks.into(),
        }
    }
}

impl Stream for DribblingBody {
    type Item = Result<Vec<u8>, ()>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.chunks.is_empty() {
            return Poll::Ready(None);
        }
        if self.stall_left > 0 {
            self.stall_left -= 1;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        self.stall_left = self.stall_polls;
        Poll::Ready(self.chunks.pop_front().map(Ok))
    }
}

const RESULT_BODY: &[u8] = br#"{"status":"repaired","exit_code":0,"file_count":3}"#;

#[test]
fn contract_controls_are_unchanged() {
    assert_eq!(
        repair_unavailable_fault(),
        ApiFault::new(503, "repair_unavailable"),
        "the front route's retryable verdict must stay 503 repair_unavailable"
    );
    assert_eq!(MAX_RESULT_BYTES, 1 << 20);
    let mut body = vec![0u8; MAX_RESULT_BYTES - 3];
    assert!(push_chunk_capped(&mut body, &[1, 2, 3], MAX_RESULT_BYTES));
    assert_eq!(body.len(), MAX_RESULT_BYTES);
    assert!(!push_chunk_capped(&mut body, &[9], MAX_RESULT_BYTES));
    assert_eq!(
        body.len(),
        MAX_RESULT_BYTES,
        "excess must never be retained"
    );
}

#[test]
fn fast_reply_relays_status_and_bytes_verbatim() {
    let out = drive(settle_do_reply(
        ready_fetch(
            200,
            vec![
                Ok(RESULT_BODY[..20].to_vec()),
                Ok(Vec::new()),
                Ok(RESULT_BODY[20..].to_vec()),
            ],
        ),
        no_deadline(),
    ));
    assert_eq!(out, Ok((200, RESULT_BODY.to_vec())));
}

#[test]
fn non_200_replies_relay_verbatim_not_remapped() {
    for (status, body) in [
        (404u16, &br#"{"error":"scratch_missing"}"#[..]),
        (400, &br#"{"error":"invalid_request"}"#[..]),
        (409, &br#"{"error":"repair_manifest_conflict"}"#[..]),
        (503, &br#"{"error":"scratch_unavailable"}"#[..]),
    ] {
        let out = drive(settle_do_reply(
            ready_fetch(status, vec![Ok(body.to_vec())]),
            no_deadline(),
        ));
        assert_eq!(
            out,
            Ok((status, body.to_vec())),
            "status {status} must relay verbatim, not collapse to 503"
        );
    }
    let out = drive(settle_do_reply(ready_fetch(200, vec![]), no_deadline()));
    assert_eq!(out, Ok((200, Vec::new())));
    let out = drive(settle_do_reply(
        std::future::ready(Err::<(u16, ChunkStream), ()>(())),
        no_deadline(),
    ));
    assert_eq!(out, Err(repair_unavailable_fault()));
}

#[test]
fn exact_cap_reply_is_admitted_through_the_seam() {
    let mut big = RESULT_BODY.to_vec();
    big.resize(MAX_RESULT_BYTES, b' ');
    let mid = big.len() / 2;
    let chunks = vec![Ok(big[..mid].to_vec()), Ok(big[mid..].to_vec())];
    let out = drive(settle_do_reply(ready_fetch(200, chunks), no_deadline()));
    assert_eq!(
        out.map(|(status, bytes)| (status, bytes.len())),
        Ok((200, MAX_RESULT_BYTES)),
        "a reply at exactly MAX_RESULT_BYTES across chunks must be admitted"
    );
}

#[test]
fn cap_plus_one_reply_is_repair_unavailable() {
    let mut big = RESULT_BODY.to_vec();
    big.resize(MAX_RESULT_BYTES + 1, b' ');
    let mid = big.len() / 2;
    let chunks = vec![Ok(big[..mid].to_vec()), Ok(big[mid..].to_vec())];
    let out = drive(settle_do_reply(ready_fetch(200, chunks), no_deadline()));
    assert_eq!(
        out,
        Err(repair_unavailable_fault()),
        "the chunk crossing MAX_RESULT_BYTES must abort as repair_unavailable, excess never retained"
    );
}

#[test]
fn chunk_transport_error_after_a_complete_prefix_is_repair_unavailable() {
    let out = drive(settle_do_reply(
        ready_fetch(200, vec![Ok(RESULT_BODY.to_vec()), Err(())]),
        no_deadline(),
    ));
    assert_eq!(
        out,
        Err(repair_unavailable_fault()),
        "a chunk error after a complete prefix must fail whole, never relay the prefix"
    );
}

#[test]
fn stalled_headers_abort_as_repair_unavailable_at_the_deadline() {
    let out = drive(settle_do_reply(hanging_fetch(), expired_deadline()));
    assert_eq!(
        out,
        Err(repair_unavailable_fault()),
        "object reply headers that never arrive must settle as 503 repair_unavailable at expiry"
    );
    let out = drive(settle_do_reply(
        hanging_fetch(),
        FiresAfterPolls { remaining: 2 },
    ));
    assert_eq!(out, Err(repair_unavailable_fault()));
}

#[test]
fn fired_deadline_wins_over_simultaneously_ready_headers() {
    let out = drive(settle_do_reply(
        ready_fetch(200, vec![Ok(RESULT_BODY.to_vec())]),
        expired_deadline(),
    ));
    assert_eq!(
        out,
        Err(repair_unavailable_fault()),
        "deadline-first polling: an already-fired deadline aborts even a ready reply"
    );
}

#[test]
fn dribbling_body_cannot_reset_its_deadline() {
    let body: ChunkStream =
        Box::pin(stream::iter(vec![Ok(RESULT_BODY.to_vec())]).chain(stream::pending()));
    let fetch = std::future::ready(Ok::<(u16, ChunkStream), ()>((200, body)));
    let out = drive(settle_do_reply(fetch, FiresAfterPolls { remaining: 2 }));
    assert_eq!(
        out,
        Err(repair_unavailable_fault()),
        "a trickle-then-hang body aborts whole at the SAME deadline"
    );

    let chunks = vec![
        RESULT_BODY[..12].to_vec(),
        RESULT_BODY[12..24].to_vec(),
        RESULT_BODY[24..36].to_vec(),
        RESULT_BODY[36..].to_vec(),
    ];
    let fetch = std::future::ready(Ok::<(u16, ChunkStream), ()>((
        200,
        Box::pin(DribblingBody::new(10, chunks.clone())),
    )));
    let out = drive(settle_do_reply(fetch, FiresAfterPolls { remaining: 3 }));
    assert_eq!(
        out,
        Err(repair_unavailable_fault()),
        "a dribbling body must not extend its own deadline by making progress"
    );
    let fetch = std::future::ready(Ok::<(u16, ChunkStream), ()>((
        200,
        Box::pin(DribblingBody::new(10, chunks)),
    )));
    let out = drive(settle_do_reply(fetch, no_deadline()));
    assert_eq!(out, Ok((200, RESULT_BODY.to_vec())));
}

#[test]
fn deadline_future_is_dropped_on_success_and_on_expiry() {
    let dropped = Rc::new(Cell::new(false));
    let out = drive(settle_do_reply(
        ready_fetch(200, vec![Ok(RESULT_BODY.to_vec())]),
        DropProbeDeadline {
            dropped: dropped.clone(),
            fire: false,
        },
    ));
    assert_eq!(out, Ok((200, RESULT_BODY.to_vec())));
    assert!(
        dropped.get(),
        "the deadline future must be dropped after a successful settlement"
    );
    let dropped = Rc::new(Cell::new(false));
    let out = drive(settle_do_reply(
        hanging_fetch(),
        DropProbeDeadline {
            dropped: dropped.clone(),
            fire: true,
        },
    ));
    assert_eq!(out, Err(repair_unavailable_fault()));
    assert!(
        dropped.get(),
        "the deadline future must be dropped after an expired settlement"
    );
}

const RUNTIME_RS: &str = include_str!("../src/runtime.rs");

fn const_value_ms(source: &str, name: &str) -> u64 {
    let needle = format!("const {name}: u64 = ");
    let after = source
        .split_once(&needle)
        .unwrap_or_else(|| panic!("{name} must be declared as `const {name}: u64 = <millis>;`"))
        .1;
    let literal: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '_')
        .filter(|c| *c != '_')
        .collect();
    literal
        .parse()
        .unwrap_or_else(|_| panic!("{name} must be a plain millisecond literal, got {literal:?}"))
}

#[test]
fn do_deadline_constant_is_finite_and_outlasts_the_container_repair_budget() {
    let do_ms = const_value_ms(RUNTIME_RS, "DO_REPAIR_DEADLINE_MS");
    let container_repair_ms = const_value_ms(RUNTIME_RS, "CONTAINER_REPAIR_DEADLINE_MS");
    assert_eq!(
        container_repair_ms, 150_000,
        "pin premise: the Container repair deadline this hop must outlast is 150_000 ms"
    );
    assert!(
        do_ms > container_repair_ms,
        "DO_REPAIR_DEADLINE_MS ({do_ms}) must strictly exceed the Container's 150 s \
         repair budget: one object run also stages inputs and relays outputs, which \
         the 150 s does not include"
    );
    assert_ne!(
        do_ms, 10_000,
        "the front hop must not copy the 10 s Container base budget"
    );
    assert!(
        do_ms < 3_600_000,
        "DO_REPAIR_DEADLINE_MS ({do_ms}) must be a finite budget under one hour"
    );
}

#[test]
fn timed_out_round_cannot_be_joined_by_a_retry() {
    assert!(RUNTIME_RS.contains("try_run_round(&self.round_lock, self.run(&parsed)).await"));
    let lock = futures_util::lock::Mutex::new(());
    let mut round = Box::pin(try_run_round(
        &lock,
        std::future::pending::<Result<(), ApiFault>>(),
    ));
    let mut cx = Context::from_waker(futures_util::task::noop_waker_ref());
    assert!(round.as_mut().poll(&mut cx).is_pending());
    let retry = || try_run_round(&lock, std::future::ready(Ok(())));
    assert_eq!(drive(retry()), Err(repair_unavailable_fault()));
    drop(round);
    assert_eq!(drive(retry()), Ok(()));
}
