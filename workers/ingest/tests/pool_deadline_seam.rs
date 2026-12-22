use nntune_ingest::pool_deadline::race_against_deadline;

fn production_part(source: &str) -> &str {
    source
        .split_once("#[cfg(test)]")
        .map(|(head, _)| head)
        .unwrap_or(source)
}

fn probe_source() -> &'static str {
    include_str!("../src/pool_probe.rs")
}

fn body_source() -> &'static str {
    include_str!("../src/pool_body.rs")
}

#[tokio::test]
async fn fast_operation_wins_before_the_deadline() {
    let mut deadline = Box::pin(std::future::pending::<()>());
    let out = race_against_deadline(std::future::ready(42u32), &mut deadline).await;
    assert_eq!(out, Some(42u32));
}

#[tokio::test]
async fn fired_deadline_aborts_a_hanging_operation() {
    let mut deadline = Box::pin(std::future::ready(()));
    let out = race_against_deadline(std::future::pending::<u32>(), &mut deadline).await;
    assert_eq!(out, None);
}

/// A deadline that is fired on every poll (unlike `std::future::Ready`,
/// which panics when polled after completion): mirrors `worker::Delay`
/// after it fires, which polls `Ready` again without panicking.
struct AlwaysFired;

impl std::future::Future for AlwaysFired {
    type Output = ();
    fn poll(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        std::task::Poll::Ready(())
    }
}

#[tokio::test]
async fn fired_deadline_stays_fired_for_the_second_stage() {
    let mut deadline = AlwaysFired;
    assert_eq!(
        race_against_deadline(std::future::ready(1u32), &mut deadline).await,
        None
    );
    assert_eq!(
        race_against_deadline(std::future::ready(2u32), &mut deadline).await,
        None
    );
}

#[test]
fn probe_races_both_stages_and_expires_to_retry() {
    let prod = production_part(probe_source());
    assert!(
        prod.contains("call_pool_probe_with_deadline(env, req, POOL_PROBE_DEADLINE_MS)"),
        "production probe entry must wire the 30 s default"
    );
    assert!(
        prod.contains("race_against_deadline(fetch, &mut deadline)"),
        "probe headers fetch must race through the shared deadline helper"
    );
    assert!(
        prod.contains("race_against_deadline(body_read, &mut deadline)"),
        "probe body drain must reuse the SAME deadline (body-stage race removal fails here)"
    );
    assert!(
        prod.contains(
            "let expired = PoolProbeError::Retry {\n        after_secs: DEFAULT_RETRY_SECS,\n    };",
        ),
        "probe expiry must reuse the existing Retry variant with DEFAULT_RETRY_SECS"
    );
    assert!(
        prod.matches("Some(Err(_)) | None => return Err(expired)")
            .count()
            >= 2,
        "BOTH probe stages (headers + body) must map expiry/transport failure to expired Retry"
    );
}

#[test]
fn body_races_both_stages_and_expires_to_retry() {
    let prod = production_part(body_source());
    assert!(
        prod.contains("call_pool_body_with_deadline(env, req, POOL_BODY_DEADLINE_MS)"),
        "production body entry must wire the 25 s default"
    );
    assert!(
        prod.contains("race_against_deadline(fetch, &mut deadline)"),
        "body headers fetch must race through the shared deadline helper"
    );
    assert!(
        prod.contains("race_against_deadline(body_read, &mut deadline)"),
        "body drain must reuse the SAME deadline (body-stage race removal fails here)"
    );
    assert!(
        prod.contains(
            "let expired = PoolBodyError::Retry {\n        after_secs: DEFAULT_RETRY_SECS,\n    };",
        ),
        "body expiry must reuse the existing Retry variant with DEFAULT_RETRY_SECS"
    );
    assert!(
        prod.contains("\n                    None => return Err(expired),\n"),
        "body drain must map a fired mid-stream deadline to expired Retry"
    );
    assert!(
        prod.contains("Some(None) => break,"),
        "body drain must end the chunk loop on stream end (not on expiry)"
    );
    assert!(
        prod.contains("Some(Some(Err(_))) => return Err(unavailable)"),
        "body drain must map chunk transport failure to Retry (same value, no new variant)"
    );
}
