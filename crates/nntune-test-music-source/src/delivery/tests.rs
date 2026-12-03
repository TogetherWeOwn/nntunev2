use nntune_music_source::{verify_callback, ApiKey};
use serde_json::Value;

use super::{callback_signature, hmac_hex};
use crate::{header, MusicSourceStub, Request, Response, StubConfig};

const KEY: &str = "test-key";
const OTHER: &str = "other-key";
const CALLBACK: &str = "https://app.example.com/cb";

fn stub() -> MusicSourceStub {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.api_keys.push(OTHER.into());
    MusicSourceStub::new(config)
}

fn req(key: &str, method: &str, url: &str, body: &str) -> Request {
    let headers = vec![("Authorization".into(), format!("Bearer {key}"))];
    let (method, url, body) = (method.into(), url.into(), body.into());
    Request {
        method,
        url,
        headers,
        body,
    }
}

/// A keyless GET, as a signed-link download is sent.
fn anon(url: &str) -> Request {
    let (method, url) = ("GET".into(), url.into());
    Request {
        method,
        url,
        ..Default::default()
    }
}

fn start(s: &MusicSourceStub, key: &str, id: &str, now: u64) -> Response {
    start_to(s, key, id, CALLBACK, now)
}

fn start_to(s: &MusicSourceStub, key: &str, id: &str, cb: &str, now: u64) -> Response {
    let body = format!(r#"{{"kind":"track","source_id":"{id}","callback_url":"{cb}"}}"#);
    s.handle(&req(key, "POST", "/v1/jobs", &body), now)
}

fn link(s: &MusicSourceStub, job: &str, file: &str, now: u64) -> Response {
    let url = format!("/v1/jobs/{job}/files/{file}/link");
    s.handle(&req(KEY, "POST", &url, ""), now)
}

#[test]
fn signed_link_serves_the_flac_until_it_expires() {
    let s = stub();
    start(&s, KEY, "trk-1", 100);
    assert_eq!(link(&s, "job-1", "job-1.0", 101).status, 404); // not yet complete

    let issued = link(&s, "job-1", "job-1.0", 110).json();
    assert_eq!(issued["expires_at"], 410);
    let url = issued["url"].as_str().unwrap();
    assert!(url.starts_with("https://music.example.com/v1/files/job-1.0?") && !url.contains(KEY));
    let anonymous = anon(url);
    let flac = s.handle(&anonymous, 409);
    assert_eq!(flac.status, 200);
    assert_eq!(header(&flac.headers, "content-type"), Some("audio/flac"));
    assert_eq!(flac.body, s.config.catalogue[0].flac);

    for at in [410, 411] {
        assert_eq!(s.handle(&anonymous, at).status, 403, "expired at {at}");
    }
    // The signature covers the expiry.
    let tampered = anon(&url.replace("expires=410", "expires=999"));
    assert_eq!(s.handle(&tampered, 200).status, 403);
}

#[test]
fn links_only_for_files_the_job_published() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.concurrency_cap = 2;
    config.api_keys.push(OTHER.into());
    let s = MusicSourceStub::new(config);
    start(&s, KEY, "trk-1", 0);
    start(&s, KEY, "trk-2", 0);
    let own = link(&s, "job-2", "job-2.0", 3);
    assert_eq!(own.status, 200, "job-2's own file");
    let other = req(OTHER, "POST", "/v1/jobs/job-2/files/job-2.0/link", "");
    assert_eq!(s.handle(&other, 3).status, 404, "another key's job");
    // Keep job-2.0's expiry and signature but ask for job-1.0's bytes.
    let url = own.json()["url"]
        .as_str()
        .unwrap()
        .replace("/job-2.0?", "/job-1.0?");
    assert_eq!(s.handle(&anon(&url), 3).status, 403);
    assert_eq!(link(&s, "job-1", "job-2.0", 3).status, 404); // another job's file
    for alias in ["job-1.00", "job-1.+0", "job-1.1", "job-1"] {
        assert_eq!(link(&s, "job-1", alias, 3).status, 404, "{alias}");
    }
}

#[test]
fn rejects_link_settings_outside_the_stub_rules() {
    let https = "https://music.example.com";
    let bad = [
        ("http://music.example.com", 300),
        ("https://localhost", 300),
        ("https://127.0.0.1", 300),
        ("https://music..example.com", 300),
        ("https://music.example.com:8443", 300),
        (https, 301),
        (https, 0),
    ];
    for (base_url, ttl) in bad {
        let mut config = StubConfig::with_default_catalogue(KEY);
        (config.base_url, config.link_ttl_secs) = (base_url.into(), ttl);
        assert!(
            std::panic::catch_unwind(|| MusicSourceStub::new(config)).is_err(),
            "{base_url} {ttl}"
        );
    }
}

#[test]
fn nothing_before_creation_and_edge_inputs_are_refused() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    (config.start_after_secs, config.complete_after_secs) = (0, 0);
    let s = MusicSourceStub::new(config);
    start(&s, KEY, "trk-1", 100);
    assert!(s.take_callbacks(99).is_empty()); // before creation
    assert_eq!(link(&s, "job-1", "job-1.0", 99).status, 404);
    assert_eq!(link(&s, "job-1", "job-1.0", 100).status, 200);
    assert_eq!(s.take_callbacks(100).len(), 1);
    let malformed = anon("/v1/files/job-1.0?expires=soon&sig=00");
    assert_eq!(s.handle(&malformed, 100).status, 403, "malformed expiry");
    start(&s, KEY, "trk-2", u64::MAX - 1);
    let overflow = link(&s, "job-2", "job-2.0", u64::MAX - 1);
    assert_eq!(overflow.status, 500, "an expiry past the clock is refused");
}

#[test]
fn one_signed_callback_per_terminal_job() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.api_keys.push(OTHER.into());
    config.fail_source_ids.push("trk-2".into());
    let s = MusicSourceStub::new(config);
    let other_cb = "https://other.example.com/hook";
    start_to(&s, KEY, "trk-1", CALLBACK, 0);
    start_to(&s, OTHER, "trk-2", other_cb, 0);
    // A poll at completion must not release a callback early: at time 2
    // the jobs are still running. They are released 301 s after completion
    // and must still be fresh for the client's 300 s skew window.
    s.handle(&req(KEY, "GET", "/v1/jobs/job-1", ""), 3);
    assert!(s.take_callbacks(2).is_empty());
    let callbacks = s.take_callbacks(304);
    assert_eq!(callbacks.len(), 2);
    assert!(s.take_callbacks(999).is_empty()); // each is sent once
    let owners = [
        (KEY, OTHER, CALLBACK, "job-1", "completed"),
        (OTHER, KEY, other_cb, "job-2", "failed"),
    ];
    for (cb, (key, wrong, url, job, status)) in callbacks.iter().zip(owners) {
        assert_eq!(cb.url, url);
        let ts = header(&cb.headers, "x-music-source-timestamp").unwrap();
        let sig = header(&cb.headers, "x-music-source-signature").unwrap();
        assert_eq!(ts, "304", "signed at release");
        let verify = |k: &str| verify_callback(&ApiKey::new(k).unwrap(), ts, sig, &cb.body, 304);
        assert!(
            verify(key) && !verify(wrong),
            "{job} is signed with its owner's key"
        );
        let polled = s
            .handle(&req(key, "GET", &format!("/v1/jobs/{job}"), ""), 304)
            .json();
        assert_eq!(
            serde_json::from_slice::<Value>(&cb.body).unwrap(),
            polled,
            "body is the job"
        );
        assert_eq!(polled["status"], status);
    }
}

#[test]
fn signatures_are_hmac_sha256_hex() {
    // RFC 4231 test case 2.
    let expected = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
    assert_eq!(hmac_hex(b"Jefe", b"what do ya want for nothing?"), expected);
    let signature = callback_signature("k", 7, b"{}");
    assert_eq!(signature, format!("sha256={}", hmac_hex(b"k", b"7.{}")));
}
