use nntune_music_source::{verify_callback, ApiKey};
use serde_json::{json, Value};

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

/// A keyless GET.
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
    let body = format!(r#"{{"type":"track","id":"{id}","callback_url":"{cb}"}}"#);
    s.handle(&req(key, "POST", "/v1/jobs", &body), now)
}

fn listing(s: &MusicSourceStub, key: &str, job: &str, now: u64) -> Response {
    s.handle(&req(key, "GET", &format!("/v1/jobs/{job}/files"), ""), now)
}

fn url_of(list: &Response, name: &str) -> String {
    let files = list.json()["files"].as_array().unwrap().clone();
    let file = files.iter().find(|f| f["name"] == name).unwrap();
    file["url"].as_str().unwrap().to_string()
}

#[test]
fn signed_link_serves_the_flac_until_it_expires() {
    let s = stub();
    start(&s, KEY, "trk-1", 100);
    let early = listing(&s, KEY, "job-1", 101).json();
    assert_eq!(
        (&early["status"], &early["files"]),
        (&json!("running"), &json!([]))
    );

    let list = listing(&s, KEY, "job-1", 110);
    assert_eq!(
        (
            list.json()["job"].as_str(),
            list.json()["expires_at"].as_u64()
        ),
        (Some("job-1"), Some(1_010))
    );
    let file = &list.json()["files"][0];
    assert_eq!(
        (&file["name"], &file["content_type"]),
        (&json!("01-01.flac"), &json!("audio/flac"))
    );
    let url = url_of(&list, "01-01.flac");
    assert!(
        url.starts_with("https://music.example.com/v1/jobs/job-1/files/01-01.flac?")
            && !url.contains(KEY)
    );
    let flac = s.handle(&req(KEY, "GET", &url, ""), 1_009);
    assert_eq!(flac.status, 200);
    assert_eq!(header(&flac.headers, "content-type"), Some("audio/flac"));
    assert_eq!(flac.body, s.config.catalogue[0].flac);
    assert_eq!(
        s.handle(&anon(&url), 200).status,
        401,
        "the download needs the key"
    );

    for at in [1_010, 1_011] {
        assert_eq!(
            s.handle(&req(KEY, "GET", &url, ""), at).status,
            403,
            "expired at {at}"
        );
    }
    // The signature covers the expiry.
    let tampered = url.replace("expires=1010", "expires=9999");
    assert_eq!(s.handle(&req(KEY, "GET", &tampered, ""), 200).status, 403);
}

#[test]
fn links_only_for_files_the_job_stored() {
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.concurrency_cap = 2;
    config.api_keys.push(OTHER.into());
    let s = MusicSourceStub::new(config);
    start(&s, KEY, "trk-1", 0);
    let album = r#"{"type":"album","id":"alb-1"}"#;
    s.handle(&req(KEY, "POST", "/v1/jobs", album), 0);
    let list = listing(&s, KEY, "job-2", 3);
    // Tracks, then cover art; every URL shares the listing's expiry.
    let (body, cat) = (list.json(), &s.config.catalogue);
    let expires = body["expires_at"].as_u64().unwrap();
    let want = [
        ("01-01.flac", "audio/flac", cat[0].flac.len()),
        ("01-02.flac", "audio/flac", cat[1].flac.len()),
        ("cover.jpg", "image/jpeg", crate::jobs::COVER.len()),
    ];
    let files = body["files"].as_array().unwrap();
    assert_eq!(files.len(), want.len());
    for (f, (name, content_type, bytes)) in files.iter().zip(want) {
        let got = (&f["name"], &f["content_type"], &f["bytes"]);
        assert_eq!(got, (&json!(name), &json!(content_type), &json!(bytes)));
        let url = f["url"].as_str().unwrap();
        assert!(
            url.contains(&format!("/files/{name}?expires={expires}&")),
            "{url}"
        );
    }
    assert_eq!(
        listing(&s, OTHER, "job-2", 3).status,
        404,
        "another key's job"
    );
    let url = url_of(&list, "01-02.flac");
    assert_eq!(
        s.handle(&req(OTHER, "GET", &url, ""), 3).status,
        404,
        "another key"
    );
    // Keep job-2's expiry and signature but ask for job-1's bytes.
    let other_job = url.replace("/job-2/", "/job-1/");
    assert_eq!(s.handle(&req(KEY, "GET", &other_job, ""), 3).status, 403);
    // The signature covers the file name too.
    let swapped = url.replace("/01-02.flac?", "/01-01.flac?");
    assert_eq!(s.handle(&req(KEY, "GET", &swapped, ""), 3).status, 403);
    // A validly signed name the job never stored, or an alias of one, is unknown.
    for name in ["99-99.flac", "01-02.FLAC", "./01-02.flac"] {
        let sig = s.link_sig("job-2", name, 903);
        let signed = format!("/v1/jobs/job-2/files/{name}?expires=903&signature={sig}");
        assert_eq!(
            s.handle(&req(KEY, "GET", &signed, ""), 3).status,
            404,
            "{name}"
        );
    }
    let cover = s.handle(&req(KEY, "GET", &url_of(&list, "cover.jpg"), ""), 3);
    assert_eq!(header(&cover.headers, "content-type"), Some("image/jpeg"));
}

#[test]
fn rejects_link_settings_outside_the_stub_rules() {
    let https = "https://music.example.com";
    let bad = [
        ("http://music.example.com", 900),
        ("https://localhost", 900),
        ("https://127.0.0.1", 900),
        ("https://music..example.com", 900),
        ("https://music.example.com:8443", 900),
        (https, 901),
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
    assert_eq!(listing(&s, KEY, "job-1", 99).json()["files"], json!([]));
    assert_eq!(
        listing(&s, KEY, "job-1", 100).json()["files"][0]["name"],
        "01-01.flac"
    );
    assert_eq!(s.take_callbacks(100).len(), 1);
    let malformed = "/v1/jobs/job-1/files/01-01.flac?expires=soon&signature=00";
    assert_eq!(
        s.handle(&req(KEY, "GET", malformed, ""), 100).status,
        403,
        "malformed expiry"
    );
    start(&s, KEY, "trk-2", u64::MAX - 1);
    let overflow = listing(&s, KEY, "job-2", u64::MAX - 1);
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
        (KEY, OTHER, CALLBACK, "job-1", "done"),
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
