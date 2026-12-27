use nntune_ingest::library::with_db_deadline;
use nntune_ingest::retry::{JobError, ERR_WRITE_FAILED};
use std::cell::Cell;
use std::future::{pending, ready, Future};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

fn finish<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(futures_util::task::noop_waker_ref());
    for _ in 0..32 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
    panic!("database operation did not expire within 32 deterministic polls");
}

struct FiresAfter(u8);

impl Future for FiresAfter {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 == 0 {
            Poll::Ready(())
        } else {
            self.0 -= 1;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

#[test]
fn stalled_upsert_expires_to_detail_free_transient_job_error() {
    let on_expiry = || JobError::transient(ERR_WRITE_FAILED, "library database unavailable");
    let timeout = JobError {
        code: "write_failed",
        detail: "library database unavailable".into(),
        transient: true,
        retry_after_secs: None,
        made_progress: false,
    };
    let stalled = finish(with_db_deadline(
        pending::<Result<u64, JobError>>(),
        FiresAfter(3),
        on_expiry,
    ));
    assert_eq!(stalled.unwrap_err(), timeout);

    let account_deleting = JobError {
        code: "account_deleting",
        detail: "account is being deleted".into(),
        transient: false,
        retry_after_secs: None,
        made_progress: false,
    };
    for (delay, expected) in [(2, account_deleting), (3, timeout)] {
        let upsert = async {
            FiresAfter(delay).await;
            nntune_ingest::library::upsert_job_result(0)
        };
        assert_eq!(
            finish(with_db_deadline(upsert, FiresAfter(3), on_expiry)),
            Err(expected),
            "zero-row upsert after {delay} pending polls"
        );
    }
}

#[test]
fn pending_operation_waits_until_deadline_actually_fires() {
    let mut future = std::pin::pin!(with_db_deadline(
        pending::<Result<(), ()>>(),
        FiresAfter(3),
        || (),
    ));
    let mut cx = Context::from_waker(futures_util::task::noop_waker_ref());
    for _ in 0..3 {
        assert!(future.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(future.as_mut().poll(&mut cx), Poll::Ready(Err(())));
}

#[test]
fn fast_success_is_preserved_without_calling_expiry_factory() {
    assert_eq!(
        finish(with_db_deadline(ready(Ok::<_, ()>(17)), pending(), || {
            panic!("unexpired operation must not evaluate its timeout error")
        })),
        Ok(17)
    );
}

#[test]
fn ready_driver_failure_preserves_existing_classification() {
    let error = finish(with_db_deadline(
        ready(Err::<(), _>(JobError::permanent(
            ERR_WRITE_FAILED,
            "library database schema mismatch",
        ))),
        pending(),
        || panic!("a completed driver failure is not a deadline expiry"),
    ))
    .unwrap_err();
    assert_eq!(error.code, "write_failed");
    assert_eq!(error.detail, "library database schema mismatch");
    assert!(!error.transient);
}

struct DropWitness(Rc<Cell<bool>>);
impl Drop for DropWitness {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

#[test]
fn timeout_drops_the_inflight_operation_instead_of_detaching_it() {
    let dropped = Rc::new(Cell::new(false));
    let witness = DropWitness(dropped.clone());
    let operation = async move {
        let _witness = witness;
        pending::<Result<(), ()>>().await
    };
    assert_eq!(
        finish(with_db_deadline(operation, FiresAfter(3), || ())),
        Err(())
    );
    assert!(
        dropped.get(),
        "expired connect/query must not keep running detached"
    );
}

#[test]
fn one_deadline_bounds_the_whole_multistatement_operation() {
    let first_statement_finished = Cell::new(false);
    let operation = async {
        ready(Ok::<_, ()>(1)).await?;
        first_statement_finished.set(true);
        pending::<Result<(), ()>>().await
    };
    assert_eq!(
        finish(with_db_deadline(operation, FiresAfter(3), || ())),
        Err(())
    );
    assert!(first_statement_finished.get());
}
