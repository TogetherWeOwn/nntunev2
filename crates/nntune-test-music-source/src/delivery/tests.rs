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

fn start(s: &MusicSourceStub, key: &str, id: &str, now: u64) -> Response {
    let body = format!(r#"{{"kind":"track","source_id":"{id}","callback_url":"{CALLBACK}"}}"#);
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
    assert_eq!(
        link(&s, "job-1", "job-1.0", 101).status,
        404,
        "no link before completion"
    );

    let issued = link(&s, "job-1", "job-1.0", 110).json();
    assert_eq!(issued["expires_at"], 410);
    let url = issued["url"].as_str().unwrap();
    assert!(url.starts_with("https://music.example.com/v1/files/job-1.0?") && !url.contains(KEY));
    let anonymous = Request {
        method: "GET".into(),
        url: url.into(),
        ..Default::default()
    };
    let flac = s.handle(&anonymous, 409);
    assert_eq!(header(&flac.headers, "content-type"), Some("audio/flac"));
    assert_eq!(flac.body, s.config.catalogue[0].flac);

    assert_eq!(
        s.handle(&anonymous, 410).status,
        403,
        "expired at expires_at"
    );
    let tampered = Request {
        url: url.replace("expires=410", "expires=999"),
        ..anonymous
    };
    assert_eq!(
        s.handle(&tampered, 200).status,
        403,
        "signature covers expiry"
    );
}

#[test]
fn links_only_for_files_the_job_published() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.concurrency_cap = 2;
    let s = MusicSourceStub::new(config);
    start(&s, KEY, "trk-1", 0);
    start(&s, KEY, "trk-2", 0);
    assert_eq!(
        link(&s, "job-2", "job-2.0", 3).status,
        200,
        "job-2's own file"
    );
    assert_eq!(
        link(&s, "job-1", "job-2.0", 3).status,
        404,
        "another job's real file"
    );
    for alias in ["job-1.00", "job-1.+0", "job-1.1", "job-1"] {
        assert_eq!(link(&s, "job-1", alias, 3).status, 404, "{alias}");
    }
}

#[test]
fn rejects_link_settings_the_client_refuses() {
    let https = "https://music.example.com";
    let bad = [
        ("http://music.example.com", 300),
        ("https://localhost", 300),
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
fn one_signed_callback_per_terminal_job() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.fail_source_ids.push("trk-2".into());
    config.concurrency_cap = 2;
    let s = MusicSourceStub::new(config);
    start(&s, KEY, "trk-1", 0);
    start(&s, KEY, "trk-2", 0);
    assert!(s.take_callbacks(2).is_empty());

    let callbacks = s.take_callbacks(4);
    assert_eq!(callbacks.len(), 2);
    assert!(s.take_callbacks(9).is_empty(), "each callback is sent once");
    let mut statuses = Vec::new();
    for (n, cb) in callbacks.iter().enumerate() {
        assert_eq!(cb.url, CALLBACK);
        assert_eq!(header(&cb.headers, "x-music-source-timestamp"), Some("4"));
        let signature = header(&cb.headers, "x-music-source-signature");
        assert_eq!(
            signature,
            Some(callback_signature(KEY, 4, &cb.body).as_str())
        );
        let body: Value = serde_json::from_slice(&cb.body).unwrap();
        let polled = s.handle(&req(KEY, "GET", &format!("/v1/jobs/job-{}", n + 1), ""), 4);
        assert_eq!(body, polled.json(), "callback body is the job object");
        statuses.push(body["status"].clone());
    }
    assert_eq!(statuses, ["completed", "failed"]);
}

#[test]
fn signatures_are_hmac_sha256_hex() {
    // RFC 4231 test case 2.
    let expected = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
    assert_eq!(hmac_hex(b"Jefe", b"what do ya want for nothing?"), expected);
    let signature = callback_signature("k", 7, b"{}");
    assert_eq!(signature, format!("sha256={}", hmac_hex(b"k", b"7.{}")));
}
