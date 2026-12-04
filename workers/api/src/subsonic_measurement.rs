//! Default-off staging fixture mount. There is no catalogue DB connector here.

use nntune_subsonic::staging_rejection::{RejectionFormat, StagingRejection, StagingRejection::*};
use worker::js_sys::JsString;
use worker::{web_sys, web_sys::Request, Env, Response, Result as WorkerResult};

use crate::staging_runner_auth::authorized_runner;
use crate::subsonic_experiment_gate::{Deployment, Lease};
use crate::subsonic_request_metadata::{is_ascii_literal, property, request_url};
use crate::subsonic_staging::{request_header, respond_fixed_rejection};
use crate::worker_entry::with_deadline;

use self::schedule::Schedule;

#[cfg(not(feature = "staging-body-wasm-test"))]
mod connection;
mod schedule;

#[cfg(all(
    feature = "billing-owned-wasm-test",
    not(feature = "staging-body-wasm-test")
))]
pub(crate) use connection::test_connect_deadline;

fn var(env: &Env, name: &str) -> Option<String> {
    env.var(name).ok().map(|value| value.to_string())
}

fn admitted<'a>(
    request: &web_sys::Request,
    env: &Env,
    now: u64,
    raw: &'a str,
) -> Option<(Lease<'a>, Schedule)> {
    if var(env, "SUBSONIC_MEASUREMENT_ENABLE").as_deref() != Some("1")
        || var(env, "SUBSONIC_MEASUREMENT_STAGE").as_deref() != Some("staging")
    {
        return None;
    }
    let stage_host = var(env, "RP_ID")?;
    let sha = var(env, "BUILD_SHA")?;
    let method: JsString = property(request.as_ref(), "method").ok()?;
    if !is_ascii_literal(&method, "POST") {
        return None;
    }
    let url = request_url(request).ok()?;
    let path: JsString = property(&url, "pathname").ok()?;
    if !["/rest/getArtists", "/rest/getArtist", "/rest/getAlbum"]
        .iter()
        .any(|literal| is_ascii_literal(&path, literal))
    {
        return None;
    }
    let scheme: JsString = property(&url, "protocol").ok()?;
    let host: JsString = property(&url, "host").ok()?;
    let (lease, cases) = (raw.len() <= 640).then_some(raw)?.split_once(';')?;
    let lease = Lease::admit(
        &Deployment {
            is_staging: true,
            staging_host: &stage_host,
            revision: &sha,
            now_utc_seconds: now,
        },
        (is_ascii_literal(&scheme, "https:") && is_ascii_literal(&host, &stage_host))
            .then_some(stage_host.as_str()),
        Some("1"),
        Some(lease),
    )?;
    Some((lease, Schedule::parse(cases)?))
}

fn runner_case(
    request: &web_sys::Request,
    env: &Env,
    schedule: Schedule,
    now: u64,
) -> Option<schedule::Case> {
    authorized_runner(request, env, now, "SUBSONIC_MEASUREMENT_RUNNER")?;
    // Match only a scheduled literal in JS; do not copy selector values into Rust.
    schedule.resolve(&request_header(request, "x-subsonic-measurement-case")?)
}

async fn within_request(
    operation: impl std::future::Future<Output = WorkerResult<Response>>,
    timeout_ms: u64,
) -> WorkerResult<Response> {
    with_deadline(async { Ok(operation.await) }, timeout_ms, BusyOrCapacity)
        .await
        .unwrap_or_else(reject)
}

fn reject(reason: StagingRejection) -> WorkerResult<Response> {
    respond_fixed_rejection(reason, RejectionFormat::Xml)
}

/// Whether a measurement lease is configured: the first check [`mount`]
/// makes. The fetch entry gates on it synchronously so requests without a
/// lease never instantiate (or compile) the mount future.
#[cfg(all(
    feature = "subsonic-staging-measurement",
    not(feature = "staging-body-wasm-test")
))]
pub(super) fn leased(env: &Env) -> bool {
    var(env, "SUBSONIC_MEASUREMENT_LEASE").is_some()
}

#[cfg(all(
    feature = "subsonic-staging-measurement",
    not(feature = "staging-body-wasm-test")
))]
pub(super) async fn mount(request: &web_sys::Request, env: &Env) -> Option<WorkerResult<Response>> {
    let raw = var(env, "SUBSONIC_MEASUREMENT_LEASE")?;
    let now_ms = worker::Date::now().as_millis();
    let now = now_ms / 1000;
    let (lease, schedule) = admitted(request, env, now, &raw)?;
    let Some(case) = runner_case(request, env, schedule, now) else {
        return Some(crate::subsonic_staging_response::finish_document(Ok(None)));
    };
    Some(connection::respond(request, env, lease, case, now_ms).await)
}

#[cfg(feature = "staging-body-wasm-test")]
mod wasm_test {
    use super::*;
    use worker::js_sys::Array;
    use worker::wasm_bindgen::{self, prelude::*};

    #[wasm_bindgen]
    pub fn staging_measurement_case(
        request: web_sys::Request,
        env: Env,
        now: u32,
    ) -> Option<Array> {
        let raw = var(&env, "SUBSONIC_MEASUREMENT_LEASE")?;
        let now = u64::from(now);
        let (_, schedule) = admitted(&request, &env, now, &raw)?;
        let case = runner_case(&request, &env, schedule, now)?;
        case.catalogue()?;
        Some(Array::of2(
            &JsValue::from_str(case.fixture_id()),
            &case.headroom().map_or(JsValue::UNDEFINED, JsValue::from),
        ))
    }
}
