use std::cell::Cell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use futures_util::stream::{self, Stream};
use futures_util::StreamExt;
use nntune_ingest::repair::{classify_repair_reply, settle_repair_call, RepairCall};

const CAP_BYTES: usize = 64 << 10;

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

fn repaired_body_of_len(total_len: usize) -> Vec<u8> {
    const PREFIX: &[u8] = br#"{"status":"repaired","pad":""#;
    const SUFFIX: &[u8] = br#""}"#;
    assert!(total_len >= PREFIX.len() + SUFFIX.len());
    let mut body = Vec::with_capacity(total_len);
    body.extend_from_slice(PREFIX);
    body.extend_from_slice(&vec![b'x'; total_len - PREFIX.len() - SUFFIX.len()]);
    body.extend_from_slice(SUFFIX);
    body
}

fn split2(body: Vec<u8>) -> Vec<Result<Vec<u8>, ()>> {
    let mid = body.len() / 2;
    vec![Ok(body[..mid].to_vec()), Ok(body[mid..].to_vec())]
}

#[test]
fn classifier_controls_are_unchanged() {
    assert_eq!(
        classify_repair_reply(
            200,
            br#"{"status":"repaired","exit_code":0,"file_count":3}"#
        ),
        RepairCall::Repaired
    );
    assert_eq!(
        classify_repair_reply(400, br#"{"error":"invalid_request"}"#),
        RepairCall::Unrepairable
    );
    assert_eq!(
        classify_repair_reply(503, br#"{"error":"repair_unavailable"}"#),
        RepairCall::Retry,
        "the inner hop's expiry verdict must keep classifying Retry at ingest"
    );
    assert_eq!(classify_repair_reply(200, b"not json"), RepairCall::Retry);
}

#[test]
fn fast_repaired_reply_settles_repaired() {
    let out = drive(settle_repair_call(
        ready_fetch(
            200,
            vec![
                Ok(br#"{"status":"repaired","#.to_vec()),
                Ok(Vec::new()),
                Ok(br#""exit_code":0,"file_count":3}"#.to_vec()),
            ],
        ),
        no_deadline(),
    ));
    assert_eq!(out, RepairCall::Repaired);
}

#[test]
fn fast_failure_statuses_keep_their_classification() {
    let terminal = drive(settle_repair_call(
        ready_fetch(400, vec![Ok(br#"{"error":"invalid_request"}"#.to_vec())]),
        no_deadline(),
    ));
    assert_eq!(terminal, RepairCall::Unrepairable);
    let unrepairable = drive(settle_repair_call(
        ready_fetch(
            200,
            vec![Ok(
                br#"{"status":"unrepairable","exit_code":6,"file_count":0}"#.to_vec(),
            )],
        ),
        no_deadline(),
    ));
    assert_eq!(unrepairable, RepairCall::Unrepairable);
    let unavailable = drive(settle_repair_call(
        ready_fetch(503, vec![Ok(br#"{"error":"repair_unavailable"}"#.to_vec())]),
        no_deadline(),
    ));
    assert_eq!(unavailable, RepairCall::Retry);
    let transport = drive(settle_repair_call(
        std::future::ready(Err::<(u16, ChunkStream), ()>(())),
        no_deadline(),
    ));
    assert_eq!(transport, RepairCall::Retry);
}

#[test]
fn cap_plus_one_reply_retries_without_classifying_a_prefix() {
    let body = repaired_body_of_len(CAP_BYTES + 1);
    assert_eq!(body.len(), 65_537);
    let out = drive(settle_repair_call(
        ready_fetch(200, split2(body)),
        no_deadline(),
    ));
    assert_eq!(
        out,
        RepairCall::Retry,
        "the 65,537th byte must fail closed to Retry: no retained excess, no truncated classification"
    );
    let mut chunks = vec![Ok(
        br#"{"status":"repaired","exit_code":0,"file_count":1}"#.to_vec()
    )];
    chunks.push(Ok(vec![b'x'; CAP_BYTES]));
    let out = drive(settle_repair_call(ready_fetch(200, chunks), no_deadline()));
    assert_eq!(out, RepairCall::Retry);
}

#[test]
fn chunk_transport_error_after_a_complete_prefix_retries() {
    let out = drive(settle_repair_call(
        ready_fetch(
            200,
            vec![
                Ok(br#"{"status":"repaired","exit_code":0,"file_count":1}"#.to_vec()),
                Err(()),
            ],
        ),
        no_deadline(),
    ));
    assert_eq!(
        out,
        RepairCall::Retry,
        "a chunk error after a complete prefix must fail whole, never classify the prefix"
    );
}

#[test]
fn stalled_headers_abort_to_retry_at_the_deadline() {
    let out = drive(settle_repair_call(hanging_fetch(), expired_deadline()));
    assert_eq!(
        out,
        RepairCall::Retry,
        "headers that never arrive must settle as Retry when the deadline fires, not pend forever"
    );
    let out = drive(settle_repair_call(
        hanging_fetch(),
        FiresAfterPolls { remaining: 2 },
    ));
    assert_eq!(out, RepairCall::Retry);
}

#[test]
fn fired_deadline_wins_over_simultaneously_ready_headers() {
    let out = drive(settle_repair_call(
        ready_fetch(
            200,
            vec![Ok(
                br#"{"status":"repaired","exit_code":0,"file_count":1}"#.to_vec()
            )],
        ),
        expired_deadline(),
    ));
    assert_eq!(out, RepairCall::Retry);
}

#[test]
fn dribbling_body_cannot_reset_its_deadline() {
    let body: ChunkStream = Box::pin(
        stream::iter(vec![Ok(
            br#"{"status":"repaired","exit_code":0,"file_count":1}"#.to_vec(),
        )])
        .chain(stream::pending()),
    );
    let fetch = std::future::ready(Ok::<(u16, ChunkStream), ()>((200, body)));
    let out = drive(settle_repair_call(fetch, FiresAfterPolls { remaining: 2 }));
    assert_eq!(
        out,
        RepairCall::Retry,
        "a trickle-then-hang body aborts whole at the SAME deadline, never a partial verdict"
    );

    let chunks = vec![
        br#"{"status":"#.to_vec(),
        br#""repaired","#.to_vec(),
        br#""exit_code":0,"#.to_vec(),
        br#""file_count":1}"#.to_vec(),
    ];
    let fetch = std::future::ready(Ok::<(u16, ChunkStream), ()>((
        200,
        Box::pin(DribblingBody::new(10, chunks.clone())),
    )));
    let out = drive(settle_repair_call(fetch, FiresAfterPolls { remaining: 3 }));
    assert_eq!(
        out,
        RepairCall::Retry,
        "a dribbling body must not extend its own deadline by making progress"
    );
    let fetch = std::future::ready(Ok::<(u16, ChunkStream), ()>((
        200,
        Box::pin(DribblingBody::new(10, chunks)),
    )));
    let out = drive(settle_repair_call(fetch, no_deadline()));
    assert_eq!(out, RepairCall::Repaired);
}

#[test]
fn deadline_future_is_dropped_on_success_and_on_expiry() {
    let dropped = Rc::new(Cell::new(false));
    let out = drive(settle_repair_call(
        ready_fetch(
            200,
            vec![Ok(
                br#"{"status":"repaired","exit_code":0,"file_count":1}"#.to_vec()
            )],
        ),
        DropProbeDeadline {
            dropped: dropped.clone(),
            fire: false,
        },
    ));
    assert_eq!(out, RepairCall::Repaired);
    assert!(
        dropped.get(),
        "the deadline future must be dropped after a successful settlement"
    );
    let dropped = Rc::new(Cell::new(false));
    let out = drive(settle_repair_call(
        hanging_fetch(),
        DropProbeDeadline {
            dropped: dropped.clone(),
            fire: true,
        },
    ));
    assert_eq!(out, RepairCall::Retry);
    assert!(
        dropped.get(),
        "the deadline future must be dropped after an expired settlement"
    );
}
