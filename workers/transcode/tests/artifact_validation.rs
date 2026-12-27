use std::future::{pending, ready};

use futures_util::{future::abortable, stream, FutureExt, StreamExt};
use nntune_core::par2::scratch::sha256_hex;
use nntune_transcode::contract::{
    classify_container_reply, settle_do_reply, ApiFault, ContainerOutcome,
};
use serde_json::json;

const RUNTIME_RS: &str = include_str!("../src/runtime.rs");

fn normalized() -> String {
    RUNTIME_RS.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fn_slice(name: &str) -> String {
    let text = normalized();
    let start = text
        .find(&format!("async fn {name}"))
        .unwrap_or_else(|| panic!("runtime.rs has no async fn {name}"));
    let rest = &text[start + 10..];
    let end = rest.find("async fn ").unwrap_or(rest.len());
    rest[..end].to_string()
}

#[test]
fn container_status_must_be_a_string_even_with_valid_artifact_claims() {
    let mut reply = json!({
        "status": "transcoded",
        "exit_code": 0,
        "artifact_sha256": sha256_hex(&[0; 1024]),
        "byte_size": 1024,
    });
    assert!(matches!(
        classify_container_reply(200, reply.to_string().as_bytes()),
        ContainerOutcome::Done(_)
    ));

    reply["status"] = json!({"transcoded": null});
    assert_eq!(
        classify_container_reply(200, reply.to_string().as_bytes()),
        ContainerOutcome::Forward(502, "container_unavailable".into())
    );
}

#[test]
fn deadline_expiring_on_the_last_ready_chunk_wins_before_eof() {
    let (deadline, fire) = abortable(pending::<()>());
    let body =
        stream::iter([Ok(br#"{"status":"untranscodable"}"#.to_vec())]).inspect(|_| fire.abort());
    let fetch = ready(Ok((200, body)));
    assert_eq!(
        settle_do_reply(fetch, deadline.map(|_| ())).now_or_never(),
        Some(Err(ApiFault::new(503, "transcode_unavailable")))
    );
}

#[test]
fn run_validates_result_shape_before_fetching() {
    let run = fn_slice("run");
    let validate = run
        .find("validate_transcoded_result(&result)")
        .expect("run must call validate_transcoded_result");
    let fetch = run
        .find("fetch_artifact(")
        .expect("run must call fetch_artifact");
    assert!(
        validate < fetch,
        "a mis-shaped Container result must reject before any byte is fetched"
    );
}

#[test]
fn run_skips_fetch_for_untranscodable() {
    let run = fn_slice("run");
    let guard = run
        .find("if result.status == TranscodeStatus::Transcoded")
        .expect("run must guard the fetch on Transcoded status");
    let fetch = run.find("fetch_artifact(").expect("run must fetch");
    assert!(
        guard < fetch,
        "only a Transcoded result may reach fetch_artifact"
    );
}

#[test]
fn fetch_verifies_bytes_before_persisting() {
    let fetch = fn_slice("fetch_artifact");
    let verify = fetch
        .find("verify_artifact(&bytes, expected_sha, expected_size)")
        .expect("fetch_artifact must call verify_artifact");
    let put = fetch.find(".put(").expect("fetch_artifact must R2-put");
    assert!(verify < put, "fetched bytes must verify before the R2 put");
}
