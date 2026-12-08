//! Protected evidence for one authorized synthetic media request.

#[cfg(target_arch = "wasm32")]
use std::{cell::RefCell, pin::pin, time::Duration};

#[cfg(target_arch = "wasm32")]
use futures_util::future::{select, Either};
#[cfg(target_arch = "wasm32")]
use worker::{
    js_sys::{Date, Error, Promise},
    wasm_bindgen::JsCast,
    wasm_bindgen_futures::JsFuture,
    web_sys::{AbortController, AbortSignal},
    Delay, Env, Request,
};

#[cfg(target_arch = "wasm32")]
use super::s3_transport::hex;
#[cfg(target_arch = "wasm32")]
use crate::grant::sha256;
use crate::trace;

/// What the storage Worker says about one read in its `server-timing` header:
/// milliseconds it held the request, whether its isolate had just started,
/// and the isolate's age in milliseconds.
#[cfg(any(target_arch = "wasm32", test))]
#[derive(Debug, PartialEq, Eq)]
pub(super) struct StorageTiming {
    pub(super) entry_ms: u64,
    pub(super) new_isolate: bool,
    pub(super) age_ms: u64,
}

#[cfg(any(target_arch = "wasm32", test))]
pub(super) fn parse_storage_timing(header: &str) -> Option<StorageTiming> {
    let (mut entry_ms, mut new_isolate, mut age_ms) = (None, None, None);
    for metric in header.split(',') {
        let mut parts = metric.trim().split(';');
        let name = parts.next()?;
        for param in parts {
            let (key, value) = param.trim().split_once('=')?;
            let value = value.trim_matches('"');
            match (name, key) {
                ("entry", "dur") => entry_ms = value.parse().ok(),
                ("age", "dur") => age_ms = value.parse().ok(),
                ("isolate", "desc") => new_isolate = Some(value == "new"),
                _ => {}
            }
        }
    }
    Some(StorageTiming {
        entry_ms: entry_ms?,
        new_isolate: new_isolate?,
        age_ms: age_ms?,
    })
}

/// Reads worth a log line: slow ones, any answered from a new isolate, and
/// one in sixteen of the rest so the fast side can be compared.
#[cfg(any(target_arch = "wasm32", test))]
pub(super) fn worth_logging(wait_ms: u64, timing: &StorageTiming, draw: u64) -> bool {
    wait_ms >= 150 || timing.new_isolate || draw.is_multiple_of(16)
}

fn observation_id<'a>(
    selected_environment: bool,
    selector: &'a str,
    request_trace: &str,
    track_digest: &str,
) -> Option<&'a str> {
    let (observation_id, expected_track) = selector.split_once(':')?;
    (selected_environment
        && trace::is_valid_trace_id(observation_id)
        && trace::is_valid_trace_id(request_trace)
        && expected_track == track_digest)
        .then_some(observation_id)
}

#[cfg(target_arch = "wasm32")]
pub(super) struct ReadObservation {
    trace: String,
    observation_id: String,
    cancellation: RefCell<Option<(Promise, AbortSignal)>>,
}

#[cfg(target_arch = "wasm32")]
pub(super) fn production_smoke_enabled(env: &Env) -> Option<bool> {
    let deadline = env.secret("PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT").ok()?;
    let deadline = deadline.to_string().parse::<u64>().ok();
    let now = Date::now() as u64 / 1_000;
    Some(
        env.var("ENVIRONMENT").ok()?.to_string() == "production"
            && deadline.is_some_and(|deadline| deadline > now && deadline - now <= 1_800),
    )
}

#[cfg(target_arch = "wasm32")]
impl ReadObservation {
    /// A protected selector identifies the observation and the synthetic track.
    /// The caller supplies the track from the authenticated grant.
    pub(super) fn from_env(env: &Env, req: &Request, track: &str) -> Option<Self> {
        let environment = env.var("ENVIRONMENT").ok()?.to_string();
        let selector = env
            .var("PRIVATE_PLAYBACK_READ_OBSERVATION")
            .ok()?
            .to_string();
        let inbound = req.headers().get("x-trace-id").ok()??;
        let observation_id = observation_id(
            environment == "staging" || production_smoke_enabled(env) == Some(true),
            &selector,
            &inbound,
            &hex(&sha256(track.as_bytes())),
        )?;
        Some(Self {
            trace: inbound,
            observation_id: observation_id.to_owned(),
            cancellation: RefCell::new(None),
        })
    }

    pub(super) fn started(&self) {
        self.log("private_storage_read_started");
    }

    pub(super) fn completed(&self) {
        self.log("private_storage_read_completed");
    }

    pub(super) fn abort_pending_read(&self, read: Promise, controller: &AbortController) {
        // Workerd copies Fetch rejection errors. The trace binds the copy to
        // this observation and distinguishes it from default deadline aborts.
        let reason = Error::new(&format!("private storage observation {}", self.trace));
        self.cancellation.replace(Some((read, controller.signal())));
        controller.abort_with_reason(reason.as_ref());
    }

    pub(super) async fn confirm_abort(&self) {
        let Some((read, signal)) = self.cancellation.take() else {
            return;
        };
        let read = pin!(JsFuture::from(read));
        let timeout = pin!(Delay::from(Duration::from_secs(1)));
        // The pending Fetch read must reject with this controller's reason.
        // A fulfilled read, independent error or expired witness is inconclusive.
        if let Either::Left((Err(error), _)) = select(read, timeout).await {
            let reason = signal.reason();
            if signal.aborted()
                && error
                    .dyn_ref::<Error>()
                    .zip(reason.dyn_ref::<Error>())
                    .is_some_and(|(error, reason)| error.message() == reason.message())
            {
                self.log("private_storage_read_aborted");
            }
        }
    }

    fn log(&self, event: &str) {
        self.log_fields(event, trace::LogFields::new());
    }

    pub(super) fn delivered(&self, start: u64, end: u64) {
        let mut fields = trace::LogFields::new();
        if fields.insert_uint("range_start", start).is_ok()
            && fields.insert_uint("range_end", end).is_ok()
        {
            self.log_fields("private_storage_delivery_acknowledged", fields);
        }
    }

    fn log_fields(&self, event: &str, mut fields: trace::LogFields) {
        if fields
            .insert_str("observation_id", &self.observation_id)
            .is_err()
        {
            return;
        }
        if let Some(line) = trace::render_log_line(
            &String::from(Date::new_0().to_iso_string()),
            "info",
            &self.trace,
            event,
            &fields,
        ) {
            worker::console_log!("{}", line);
        }
    }
}

/// One line per sampled storage read: what Stream waited for the response
/// headers against what the storage Worker says it held the request, so the
/// remainder is the hop between them.
#[cfg(target_arch = "wasm32")]
pub(super) fn log_storage_read(
    trace: Option<&str>,
    kind: &str,
    status: u16,
    wait_ms: u64,
    header: Option<&str>,
) {
    let Some(timing) = header.and_then(parse_storage_timing) else {
        return;
    };
    if !worth_logging(wait_ms, &timing, Date::now() as u64) {
        return;
    }
    let mut fields = trace::LogFields::new();
    if fields.insert_str("kind", kind).is_err()
        || fields.insert_uint("status", u64::from(status)).is_err()
        || fields.insert_uint("wait_ms", wait_ms).is_err()
        || fields.insert_uint("storage_ms", timing.entry_ms).is_err()
        || fields
            .insert_bool("new_isolate", timing.new_isolate)
            .is_err()
        || fields.insert_uint("isolate_age_ms", timing.age_ms).is_err()
    {
        return;
    }
    let trace = trace
        .filter(|trace| trace::is_valid_trace_id(trace))
        .unwrap_or("00000000000000000000000000000000");
    if let Some(line) = trace::render_log_line(
        &String::from(Date::new_0().to_iso_string()),
        "info",
        trace,
        "storage_read_timing",
        &fields,
    ) {
        worker::console_log!("{}", line);
    }
}

#[cfg(test)]
mod tests {
    use super::{observation_id, parse_storage_timing, worth_logging, StorageTiming};

    #[test]
    fn storage_timing_is_read_from_the_server_timing_header() {
        let timing = parse_storage_timing(r#"entry;dur=84, isolate;desc="new", age;dur=1200"#);
        assert_eq!(
            timing,
            Some(StorageTiming {
                entry_ms: 84,
                new_isolate: true,
                age_ms: 1200
            })
        );
        assert_eq!(parse_storage_timing("cdn-cache;desc=HIT"), None);
        assert_eq!(
            parse_storage_timing(r#"entry;dur=x, isolate;desc="warm", age;dur=1"#),
            None
        );
    }

    #[test]
    fn slow_new_and_one_in_sixteen_reads_are_logged() {
        let warm = StorageTiming {
            entry_ms: 60,
            new_isolate: false,
            age_ms: 9,
        };
        assert!(!worth_logging(100, &warm, 1));
        assert!(worth_logging(150, &warm, 1));
        assert!(worth_logging(100, &warm, 32));
        let new = StorageTiming {
            new_isolate: true,
            ..warm
        };
        assert!(worth_logging(100, &new, 1));
    }

    #[test]
    fn protected_observation_is_separate_from_the_request_trace() {
        let observation = "0123456789abcdef0123456789abcdef";
        let edge_trace = "fedcba98765432100000000000000000";
        let digest = "0".repeat(64);
        let selector = format!("{observation}:{digest}");

        assert_eq!(
            observation_id(true, &selector, edge_trace, &digest),
            Some(observation),
        );
        assert_eq!(observation_id(false, &selector, edge_trace, &digest), None);
        assert_eq!(observation_id(true, &selector, "trace", &digest), None);
        assert_eq!(
            observation_id(true, &selector, edge_trace, &"1".repeat(64)),
            None
        );
        assert_eq!(observation_id(true, &digest, edge_trace, &digest), None);
    }
}
