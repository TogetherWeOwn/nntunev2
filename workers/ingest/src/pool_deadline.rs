use std::future::Future;
use std::task::Poll;

/// Bound an override to the production budget and the Worker timer's signed
/// millisecond range.
pub fn bounded_deadline_ms(requested_ms: u64, budget_ms: u64) -> Option<u64> {
    let millis = requested_ms.min(budget_ms).min(i32::MAX as u64);
    (millis != 0).then_some(millis)
}

pub async fn race_against_deadline<F, D, T>(op: F, deadline: &mut D) -> Option<T>
where
    F: Future<Output = T> + Unpin,
    D: Future<Output = ()> + Unpin,
{
    let mut op = op;
    std::future::poll_fn(|cx| {
        if std::pin::Pin::new(&mut *deadline).poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        match std::pin::Pin::new(&mut op).poll(cx) {
            Poll::Ready(output) => Poll::Ready(Some(output)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}
