use nntune_api::worker_entry::with_deadline;
use std::future::Future;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

const WATCHDOG: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq, Eq)]
struct Failure(&'static str);

struct Never;

impl Future for Never {
    type Output = Result<u8, Failure>;

    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Pending
    }
}

struct Parker {
    woken: AtomicBool,
    thread: std::thread::Thread,
}

impl Wake for Parker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
        self.thread.unpark();
    }
}

fn parker_waker(parker: &Arc<Parker>) -> Waker {
    Waker::from(Arc::clone(parker))
}

#[test]
fn expiry_arrives_through_the_callers_wake_without_repolling() {
    let parker = Arc::new(Parker {
        woken: AtomicBool::new(false),
        thread: std::thread::current(),
    });
    let waker = parker_waker(&parker);
    let mut cx = Context::from_waker(&waker);
    let mut deadline = std::pin::pin!(with_deadline(Never, 25, Failure("caller timeout")));
    let start = Instant::now();
    assert!(deadline.as_mut().poll(&mut cx).is_pending());
    let end = start + WATCHDOG;
    while !parker.woken.load(Ordering::SeqCst) {
        assert!(
            Instant::now() < end,
            "expiry never woke the caller within the 2s watchdog"
        );
        std::thread::park_timeout(Duration::from_millis(50));
    }
    assert!(
        start.elapsed() >= Duration::from_millis(25),
        "the wake must follow the budget, not precede it"
    );
    assert_eq!(
        deadline.as_mut().poll(&mut cx),
        Poll::Ready(Err(Failure("caller timeout")))
    );
}
