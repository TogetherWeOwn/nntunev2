use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures_util::stream::{self, Stream};
use nntune_transcode::contract::{settle_do_reply, transcode_unavailable_fault, MAX_RESULT_BYTES};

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

struct Dribble {
    yielded: bool,
}

impl Stream for Dribble {
    type Item = Result<Vec<u8>, ()>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.yielded {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        self.yielded = true;
        Poll::Ready(Some(Ok(vec![1u8; 8])))
    }
}

#[test]
fn completed_reply_relays_verbatim_for_every_status() {
    let chunks = vec![
        Ok(b"hello".to_vec()),
        Ok(b" ".to_vec()),
        Ok(b"world".to_vec()),
    ];
    let fetch = std::future::ready(Ok((200u16, stream::iter(chunks))));
    assert_eq!(
        drive(settle_do_reply(fetch, no_deadline())),
        Ok((200u16, b"hello world".to_vec()))
    );
    let chunks = vec![Ok(br#"{"error":"scratch_missing"}"#.to_vec())];
    let fetch = std::future::ready(Ok((404u16, stream::iter(chunks))));
    assert_eq!(
        drive(settle_do_reply(fetch, no_deadline())),
        Ok((404u16, br#"{"error":"scratch_missing"}"#.to_vec()))
    );
}

#[test]
fn expired_deadline_aborts_even_a_ready_fetch() {
    let chunks = vec![Ok(b"done".to_vec())];
    let fetch = std::future::ready(Ok((200u16, stream::iter(chunks))));
    assert_eq!(
        drive(settle_do_reply(fetch, expired_deadline())),
        Err(transcode_unavailable_fault())
    );
}

#[test]
fn chunk_error_aborts_without_a_partial_reply() {
    let chunks = vec![Ok(b"prefix".to_vec()), Err(())];
    let fetch = std::future::ready(Ok((200u16, stream::iter(chunks))));
    assert_eq!(
        drive(settle_do_reply(fetch, no_deadline())),
        Err(transcode_unavailable_fault())
    );
}

#[test]
fn over_cap_body_aborts_and_exact_cap_relays() {
    let full = vec![7u8; MAX_RESULT_BYTES];
    let chunks = vec![
        Ok(full[..MAX_RESULT_BYTES - 1].to_vec()),
        Ok(vec![8u8, 9u8]),
    ];
    let fetch = std::future::ready(Ok((200u16, stream::iter(chunks))));
    assert_eq!(
        drive(settle_do_reply(fetch, no_deadline())),
        Err(transcode_unavailable_fault())
    );
    let chunks = vec![Ok(vec![7u8; MAX_RESULT_BYTES - 1]), Ok(vec![8u8])];
    let fetch = std::future::ready(Ok((200u16, stream::iter(chunks))));
    let mut expected = vec![7u8; MAX_RESULT_BYTES - 1];
    expected.push(8u8);
    assert_eq!(
        drive(settle_do_reply(fetch, no_deadline())),
        Ok((200u16, expected))
    );
}

#[test]
fn deadline_firing_mid_drain_aborts_the_dribble() {
    let fetch = std::future::ready(Ok((200u16, Dribble { yielded: false })));
    assert_eq!(
        drive(settle_do_reply(fetch, FiresAfterPolls { remaining: 3 })),
        Err(transcode_unavailable_fault())
    );
}
