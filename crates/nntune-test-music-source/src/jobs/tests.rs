use serde_json::{json, Value};

use crate::{header, MusicSourceStub, Request, Response, StubConfig};

const KEY: &str = "test-key";
const TRK1: &str = r#"{"type":"track","id":"trk-1"}"#;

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

fn get(s: &MusicSourceStub, url: &str, now: u64) -> Response {
    s.handle(&req("GET", url, KEY, ""), now)
}

fn post(s: &MusicSourceStub, key: &str, body: &str, now: u64) -> Response {
    s.handle(&req("POST", "/v1/jobs", key, body), now)
}

fn start(s: &MusicSourceStub, kind: &str, id: &str, now: u64) -> Response {
    let body = format!(r#"{{"type":"{kind}","id":"{id}","quality":6}}"#);
    post(s, KEY, &body, now)
}

/// Each track as `disc.track=file`, in response order.
#[rustfmt::skip]
fn positions(job: &Value) -> Vec<String> {
    let tracks = job["tracks"].as_array().unwrap().iter();
    tracks.map(|t| format!("{}.{}={}", t["disc_number"], t["track_number"], t["file"])).collect()
}

#[test]
fn track_job_progresses_to_a_named_file() {
    let s = stub();
    let created = start(&s, "track", "trk-1", 100);
    assert_eq!(created.status, 202);
    let created = created.json();
    assert_eq!(
        (&created["status"], &created["quality"]),
        (&json!("queued"), &json!(6))
    );
    assert_eq!(
        (&created["type"], &created["catalog_id"]),
        (&json!("track"), &json!("trk-1"))
    );
    let running = get(&s, "/v1/jobs/job-1", 101).json();
    assert_eq!(running["status"], "running");
    let tracks = running["tracks"].as_array().unwrap();
    assert_eq!((tracks.len(), &tracks[0]["track_id"]), (1, &json!("trk-1")));
    assert_eq!(tracks[0].get("file"), Some(&Value::Null));

    let done = get(&s, "/v1/jobs/job-1", 103).json();
    assert_eq!(done["status"], "done");
    let track = &done["tracks"][0];
    assert_eq!(
        (&track["status"], &track["file"]),
        (&json!("done"), &json!("01-01.flac"))
    );
    assert_eq!(track["isrc"], "ZZNNT2600001");
    assert_eq!(track["bytes"], s.config.catalogue[0].flac.len());
    let progress = &done["progress"];
    assert_eq!(done["assets"], json!([]));
    assert_eq!(
        (&progress["tracks_done"], &progress["files"]),
        (&json!(1), &json!(1))
    );
    let default = post(&s, KEY, r#"{"type":"track","id":"trk-2"}"#, 103).json();
    assert_eq!(default["quality"], 27);
}

#[test]
fn album_job_lists_only_its_album_in_disc_and_track_order() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    let template = config.catalogue[0].clone();
    // Catalogue order differs from (disc, track) order. "x" is on another
    // album; a later "a" row sorts first, but a track job takes the first match.
    #[rustfmt::skip]
    let rows = [("a", "alb-1", 2, 1), ("x", "alb-9", 3, 3), ("a", "alb-8", 1, 0),
                ("b", "alb-1", 1, 2), ("c", "alb-1", 2, 0), ("d", "alb-1", 1, 1),
                ("e", "alb-1", 1, 1)];
    config.catalogue = rows
        .into_iter()
        .map(|(id, album, disc, track)| {
            let mut t = template.clone();
            (t.source_id, t.album_source_id) = (id.into(), album.into());
            (t.disc_number, t.track_number) = (disc, track);
            t
        })
        .collect();
    let s = MusicSourceStub::new(config);
    start(&s, "album", "alb-1", 0);
    let done = get(&s, "/v1/jobs/job-1", 3).json();
    // Five tracks of the template's FLAC plus the cover.
    let bytes = 5 * template.flac.len() + crate::jobs::COVER.len();
    assert_eq!(done["progress"]["bytes"], bytes);
    // Distinct file names, one per track in (disc, track) order; a repeated
    // position or track 0 falls back to its list index.
    #[rustfmt::skip]
    let ids = ["1.1=\"01-01.flac\"", "1.1=\"track-002.flac\"", "1.2=\"01-02.flac\"",
               "2.0=\"track-004.flac\"", "2.1=\"02-01.flac\""];
    assert_eq!(positions(&done), ids);
    assert_eq!(done["assets"][0]["file"], "cover.jpg");
    start(&s, "track", "a", 3);
    assert_eq!(
        positions(&get(&s, "/v1/jobs/job-2", 6).json()),
        ["2.1=\"02-01.flac\""]
    );
}

#[test]
fn rejects_bad_job_requests() {
    let s = stub();
    assert_eq!(start(&s, "playlist", "trk-1", 0).status, 400);
    assert_eq!(start(&s, "track", "trk-404", 0).status, 404);
    let long = "a".repeat(129);
    for id in [".", "..", "a b", long.as_str()] {
        assert_eq!(start(&s, "track", id, 0).status, 400, "{id}");
    }
    for (body, code) in [
        ("{", "invalid_json"),
        (r#"{"type":"track"}"#, "invalid_identifier"),
        (r#"{"type":"track","id":true}"#, "invalid_identifier"),
        (
            r#"{"type":"track","id":"trk-1","quality":8}"#,
            "invalid_quality",
        ),
        (
            r#"{"type":"track","id":"trk-1","extra":1}"#,
            "unknown_field",
        ),
    ] {
        let r = post(&s, KEY, body, 0);
        assert_eq!(
            (r.status, r.json()["error"].as_str()),
            (400, Some(code)),
            "{body}"
        );
    }
    let numeric = post(&s, KEY, r#"{"type":"track","id":7}"#, 0);
    assert_eq!(numeric.status, 404, "a numeric id is read as text");
    let unknown = get(&s, "/v1/jobs/job-9", 0);
    assert_eq!(
        (unknown.status, unknown.json()["error"].as_str()),
        (404, Some("not_found"))
    );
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

    let failed = get(&s, "/v1/jobs/job-1", 3).json();
    assert_eq!(failed["status"], "failed");
    let track = &failed["tracks"][0];
    assert_eq!(
        (&track["error"], &track["file"]),
        (&json!("source_unavailable"), &Value::Null)
    );
}

#[test]
fn repeated_starts_open_new_jobs() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.concurrency_cap = 2;
    let s = MusicSourceStub::new(config);
    let id = |r: Response| r.json()["id"].as_str().unwrap().to_string();
    let keyed = || {
        let mut r = req("POST", "/v1/jobs", KEY, TRK1);
        r.headers.push(("Idempotency-Key".into(), "same".into()));
        r
    };
    let (first, second) = (s.handle(&keyed(), 0), s.handle(&keyed(), 0));
    assert_eq!((first.status, second.status), (202, 202));
    assert_ne!(id(first), id(second), "an Idempotency-Key does not replay");
}

#[test]
fn per_key_cap_counts_queued_and_running_jobs() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.api_keys.push("other".into());
    config.concurrency_cap = 2;
    let s = MusicSourceStub::new(config);
    assert_eq!(start(&s, "track", "trk-1", 0).status, 202);
    assert_eq!(
        start(&s, "track", "trk-2", 0).status,
        202,
        "cap 2 admits a second job"
    );
    let busy = start(&s, "track", "trk-3", 0); // both queued
    assert_eq!(
        (busy.status, busy.json()["error"].as_str()),
        (429, Some("jobs_in_flight_limit"))
    );
    assert_eq!(header(&busy.headers, "retry-after"), Some("5"));
    assert_eq!(start(&s, "track", "trk-3", 2).status, 429, "both running");
    assert_eq!(post(&s, "other", TRK1, 2).status, 202, "the cap is per key");
    assert_eq!(
        start(&s, "track", "trk-3", 3).status,
        202,
        "slots free at completion"
    );
}
