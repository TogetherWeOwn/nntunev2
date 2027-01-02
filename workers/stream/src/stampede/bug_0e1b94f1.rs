use super::{flight_key, Singleflight};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::thread;
use std::time::Duration;

enum ReleaseOriginal {
    AfterFirstWaiter,
    AfterBothWaiters,
}

fn staggered_waiter(release: ReleaseOriginal) -> Result<&'static str, &'static str> {
    const WAIT: Duration = Duration::from_millis(500);
    let group = &Singleflight::with_timeout(WAIT);
    let key = flight_key("<slow-seg@synthetic.test>");
    let key = key.as_str();

    thread::scope(|scope| {
        let (started, ready) = channel();
        let (finish, gate) = channel();
        let original = scope.spawn(move || {
            group.call(key, || {
                started.send(()).expect("signal original fetch");
                gate.recv_timeout(Duration::from_secs(5))
                    .expect("release original");
                Err("original failed")
            })
        });
        ready.recv().expect("original fetch started");

        let (done, first) = channel();
        scope.spawn(move || {
            let result = group.call(key, || Ok("replacement"));
            done.send(result).expect("send first waiter's result");
        });

        // Join halfway through the first wait so the two deadlines differ.
        assert_eq!(first.recv_timeout(WAIT / 2), Err(RecvTimeoutError::Timeout));
        let later = scope.spawn(|| group.call(key, || panic!("unexpected third fetch")));
        assert_eq!(first.recv_timeout(WAIT * 2), Ok(Ok("replacement")));

        if matches!(release, ReleaseOriginal::AfterFirstWaiter) {
            finish.send(()).expect("release after replacement");
        }
        let result = later.join().expect("staggered waiter");
        if matches!(release, ReleaseOriginal::AfterBothWaiters) {
            finish.send(()).expect("release after both waiters");
        }
        assert_eq!(
            original.join().expect("original fetch"),
            Err("original failed")
        );
        result
    })
}

#[test]
fn waiter_that_times_out_before_the_original_fails_gets_the_replacement() {
    assert_eq!(
        staggered_waiter(ReleaseOriginal::AfterBothWaiters),
        Ok("replacement")
    );
}

/// bug 0e1b94f1: A staggered waiter gets the first success even if the original fails before its timeout.
#[test]
fn bug_0e1b94f1_staggered_waiter_gets_the_first_success_despite_a_late_error() {
    let result = staggered_waiter(ReleaseOriginal::AfterFirstWaiter);
    assert_eq!(result, Ok("replacement"), "bug 0e1b94f1");
}
