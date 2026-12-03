use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::hex;
use crate::{header, MusicSourceStub, Request, Response, StubConfig};

const KEY: &str = "test-key";

fn stub() -> MusicSourceStub {
    MusicSourceStub::new(StubConfig::with_default_catalogue(KEY))
}

fn req(method: &str, url: &str, key: &str, body: &str) -> Request {
    let headers = vec![("Authorization".into(), format!("Bearer {key}"))];
    let (method, url, body) = (method.into(), url.into(), body.into());
    Request {
        method,
        url,
        headers,
        body,
    }
}

fn get(s: &MusicSourceStub, url: &str, now: u64) -> Value {
    s.handle(&req("GET", url, KEY, ""), now).json()
}

fn start(s: &MusicSourceStub, kind: &str, id: &str, now: u64) -> Response {
    let body = format!(r#"{{"kind":"{kind}","source_id":"{id}"}}"#);
    s.handle(&req("POST", "/v1/jobs", KEY, &body), now)
}

#[test]
fn track_job_progresses_to_tagged_file() {
    let s = stub();
    let created = start(&s, "track", "trk-1", 100);
    assert_eq!(created.status, 202);
    assert_eq!(created.json()["status"], "queued");
    assert_eq!(get(&s, "/v1/jobs/job-1", 101)["status"], "running");
    assert_eq!(get(&s, "/v1/jobs/job-1", 101)["files"], json!([]));

    let done = get(&s, "/v1/jobs/job-1", 103);
    assert_eq!(done["status"], "completed");
    let file = &done["files"][0];
    assert_eq!(file["file_id"], "job-1.0");
    assert_eq!(file["isrc"], "ZZNNT2600001");
    let flac = &s.config.catalogue[0].flac;
    assert_eq!(file["bytes"], flac.len());
    assert_eq!(file["sha256"], hex(&Sha256::digest(flac)));
}

#[test]
fn album_job_lists_files_in_disc_and_track_order() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    let template = config.catalogue[0].clone();
    // Catalogue order deliberately differs from (disc, track) order.
    config.catalogue = [("a", 2, 1), ("b", 1, 2), ("c", 2, 0), ("d", 1, 1)]
        .into_iter()
        .map(|(id, disc, track)| {
            let mut t = template.clone();
            (t.source_id, t.disc_number, t.track_number) = (id.into(), disc, track);
            t
        })
        .collect();
    let s = MusicSourceStub::new(config);
    start(&s, "album", "alb-1", 0);
    let done = get(&s, "/v1/jobs/job-1", 3);
    let files = done["files"].as_array().unwrap();
    let order: Vec<_> = files
        .iter()
        .map(|f| {
            (
                f["disc_number"].as_u64().unwrap(),
                f["track_number"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(order, [(1, 1), (1, 2), (2, 0), (2, 1)]);
    let ids: std::collections::BTreeSet<_> = files
        .iter()
        .map(|f| f["file_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 4, "file ids are distinct");
}

#[test]
fn rejects_bad_job_requests() {
    let s = stub();
    assert_eq!(start(&s, "playlist", "trk-1", 0).status, 400);
    assert_eq!(start(&s, "track", "trk-404", 0).status, 404);
    for body in [
        r#"{"kind":"track"}"#,
        r#"{"kind":"track","source_id":7}"#,
        r#"{"kind":"track","source_id":"a b"}"#,
    ] {
        let r = s.handle(&req("POST", "/v1/jobs", KEY, body), 0);
        assert_eq!(r.status, 400, "{body}");
    }
    assert_eq!(s.handle(&req("POST", "/v1/jobs", KEY, "{"), 0).status, 400);
    assert_eq!(get(&s, "/v1/jobs/job-9", 0)["error"], "not_found");
}

#[test]
fn jobs_are_scoped_to_their_key_and_can_fail() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.api_keys.push("other".into());
    config.fail_source_ids.push("trk-3".into());
    let s = MusicSourceStub::new(config);
    start(&s, "track", "trk-3", 0);
    assert_eq!(
        s.handle(&req("GET", "/v1/jobs/job-1", "other", ""), 3)
            .status,
        404
    );

    let failed = get(&s, "/v1/jobs/job-1", 3);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"], "source_unavailable");
    assert_eq!(failed["files"], json!([]));
}

#[test]
fn per_key_cap_and_idempotency() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.api_keys.push("other".into());
    let s = MusicSourceStub::new(config);
    let job = |key| {
        let mut r = req(
            "POST",
            "/v1/jobs",
            key,
            r#"{"kind":"track","source_id":"trk-1"}"#,
        );
        r.headers
            .push(("Idempotency-Key".into(), "request-7".into()));
        s.handle(&r, 0).json()["job_id"].clone()
    };
    let (mine, theirs) = (job(KEY), job("other"));
    assert_ne!(
        mine, theirs,
        "the same token under another key is a new job"
    );
    assert_eq!(job(KEY), mine, "same key and token replays the job");

    // Both jobs are still queued (start_after_secs = 1): each key is at its cap.
    for key in [KEY, "other"] {
        let body = r#"{"kind":"track","source_id":"trk-2"}"#;
        let busy = s.handle(&req("POST", "/v1/jobs", key, body), 0);
        assert_eq!(busy.status, 429);
        assert_eq!(busy.json()["error"], "concurrency_limit");
        assert_eq!(header(&busy.headers, "retry-after"), Some("5"));
    }
    assert_eq!(
        start(&s, "track", "trk-2", 3).status,
        202,
        "slot frees at completion"
    );
}
