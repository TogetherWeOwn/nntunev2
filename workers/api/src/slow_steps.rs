//! Where a slow play start waited. Traces carry no statement spans, so a start
//! past `SLOW_MS` logs when each reply arrived, even if its deadline drops it.
use futures_util::FutureExt;
use std::{cell::RefCell, future::Future};

const SLOW_MS: u64 = 300;

pub(crate) fn now_ms() -> u64 {
    #[cfg(target_arch = "wasm32")]
    return worker::Date::now().as_millis();
    #[cfg(not(target_arch = "wasm32"))]
    return 0;
}

pub(crate) struct Steps<'a> {
    trace_id: &'a str,
    stage: &'static str,
    started: u64,
    marks: RefCell<Vec<(&'static str, u64)>>,
}

impl<'a> Steps<'a> {
    pub(crate) fn new(trace_id: &'a str, stage: &'static str) -> Self {
        Self {
            trace_id,
            stage,
            started: now_ms(),
            marks: RefCell::default(),
        }
    }
}

/// Records `name` as the milliseconds since the start. `None` records nothing.
pub(crate) fn mark(steps: Option<&Steps<'_>>, name: &'static str) {
    if let Some(steps) = steps {
        let at = now_ms().saturating_sub(steps.started);
        steps.marks.borrow_mut().push((name, at));
    }
}

/// [`mark`] when `step` resolves. A combinator, so the step is stored once.
pub(crate) fn timed<'a, F: Future>(
    steps: Option<&'a Steps<'a>>,
    name: &'static str,
    step: F,
) -> impl Future<Output = F::Output> + use<'a, F> {
    step.map(move |output| {
        mark(steps, name);
        output
    })
}

impl Drop for Steps<'_> {
    fn drop(&mut self) {
        let total = now_ms().saturating_sub(self.started);
        if total < SLOW_MS {
            return;
        }
        let mut fields = serde_json::json!({"stage": self.stage, "total_ms": total});
        for (name, at) in self.marks.borrow().iter() {
            fields[*name] = (*at).into();
        }
        crate::worker_entry::emit_record(
            crate::logging::Level::Warn,
            "api.play.slow",
            self.trace_id,
            fields,
        );
    }
}
