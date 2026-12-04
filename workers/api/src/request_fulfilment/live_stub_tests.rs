//! The live pull's source side against the in-process source stub (wire
//! contract v2): the HTTP client over its job and file-listing routes, the
//! regrant, and a download that maps statuses as [`WorkerDownload`] does.

use std::cell::Cell;
use std::rc::Rc;

use futures_util::stream::{self, LocalBoxStream};
use futures_util::StreamExt;
use nntune_music_source::transport::{HttpRequest, HttpResponse, Method, TransportError};
use nntune_music_source::{FetchKind, FetchRequest, HttpMusicSource, HttpTransport, JobState};
use nntune_music_source::{MusicSource, MusicSourceConfig, SourceId};
use nntune_test_music_source::{MusicSourceStub, Request, StubConfig};
use serde_json::json;

use super::fixtures::block_on;
use super::*;

pub(super) const BASE: &str = "https://source.test";
pub(super) const KEY: &str = "nntune-service-key";
pub(super) const T0: u64 = 1_800_000_000;

/// The stub as the client's transport, on a shared clock.
#[derive(Clone)]
pub(super) struct Wire {
    pub stub: Rc<MusicSourceStub>,
    pub now: Rc<Cell<u64>>,
}

impl Wire {
    pub(super) fn new() -> Self {
        let mut config = StubConfig::with_default_catalogue(KEY);
        config.base_url = BASE.into();
        let stub = Rc::new(MusicSourceStub::new(config));
        let now = Rc::new(Cell::new(T0));
        Self { stub, now }
    }

    pub(super) fn source(&self, key: &str) -> HttpMusicSource<Wire> {
        let config = MusicSourceConfig::from_settings(BASE, key).unwrap();
        HttpMusicSource::new(config, self.clone())
    }

    fn call(&self, method: &str, request: HttpRequest) -> HttpResponse {
        let request = Request {
            method: method.into(),
            url: request.url,
            headers: request.headers,
            body: request.body.unwrap_or_default(),
        };
        let r = self.stub.handle(&request, self.now.get());
        let (status, headers, body) = (r.status, r.headers, r.body);
        HttpResponse {
            status,
            headers,
            body,
        }
    }
}

impl HttpTransport for Wire {
    async fn send(&self, request: HttpRequest, _ms: u32) -> Result<HttpResponse, TransportError> {
        let method = if request.method == Method::Get {
            "GET"
        } else {
            "POST"
        };
        Ok(self.call(method, request))
    }
    async fn sleep_ms(&self, _ms: u32) {}
}

/// [`WorkerDownload`]'s contract over the stub: only a `200` opens.
pub(super) struct StubDownload(pub Wire);

impl Download for StubDownload {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        let response = self.0.call("GET", request);
        if response.status != 200 {
            return Err(status_error(response.status));
        }
        let chunks: Vec<_> = response.body.chunks(64).map(|c| Ok(c.to_vec())).collect();
        Ok(stream::iter(chunks).boxed_local())
    }
}

/// A finished stub track job's one file, with pass one's link.
fn pulled(wire: &Wire) -> PulledFile {
    let source = wire.source(KEY);
    let fetch = FetchRequest {
        kind: FetchKind::Track,
        source_id: SourceId::parse("trk-3").unwrap(),
        client_ref: SourceId::parse("r1").unwrap(),
        callback_url: None,
    };
    let job_id = block_on(source.start_fetch(&fetch)).unwrap().job_id;
    wire.now.set(T0 + 60);
    let JobState::Completed { files } = block_on(source.job_status(&job_id)).unwrap().state else {
        panic!("stub job not done");
    };
    let link = block_on(source.signed_link(&job_id, &files[0].file_id, T0 + 60));
    let (file_id, bytes) = (files[0].file_id.as_str(), files[0].bytes);
    let file = json!({ "file_id": file_id, "bytes": bytes, "status": "pending" });
    PulledFile {
        request_id: "r1".into(),
        source_job_id: job_id.to_string(),
        link: link.unwrap(),
        file: serde_json::from_value(file).unwrap(),
        release_mbid: None,
    }
}

#[test]
fn a_regrant_is_a_fresh_link_from_the_listing_or_a_fixed_refusal() {
    let wire = Wire::new();
    let mut file = pulled(&wire);
    let regrant = SourceRegrant {
        source: wire.source(KEY),
    };
    wire.now.set(T0 + 600);
    let fresh = block_on(regrant.regrant(&file, T0 + 600)).unwrap();
    assert!(fresh.is_usable(T0 + 600) && fresh.url.starts_with(BASE));
    assert!(fresh.expires_at_unix > file.link.expires_at_unix);
    let revoked = SourceRegrant {
        source: wire.source("revoked-key"),
    };
    let err = block_on(revoked.regrant(&file, T0 + 600)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "source_unauthorized"));
    file.file.file_id = "99-99.flac".into();
    let err = block_on(regrant.regrant(&file, T0 + 600)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "source_file_gone"));
    file.source_job_id = "not a job".into();
    let err = block_on(regrant.regrant(&file, T0 + 600)).unwrap_err();
    assert_eq!(err.code, "invalid_source_id");
}

#[test]
fn a_stub_link_downloads_its_file_and_a_lapsed_one_is_retried() {
    let wire = Wire::new();
    let file = pulled(&wire);
    let config = MusicSourceConfig::from_settings(BASE, KEY).unwrap();
    let request = download_request(&config, &file.link, T0 + 60).unwrap();
    let download = StubDownload(wire.clone());
    let body = block_on(download.open(request.clone())).ok().unwrap();
    let want = file.file.bytes.unwrap();
    let verified = block_on(verify_stream(body, want, None)).unwrap();
    assert_eq!(verified.bytes, want);
    // The source clock has passed the grant although ours had not.
    wire.now.set(file.link.expires_at_unix);
    let err = block_on(download.open(request)).err().unwrap();
    assert_eq!((err.retryable, err.code), (true, "download_forbidden"));
    let seen = wire.stub.seen();
    assert!(seen.iter().all(|s| s.authorized && !s.url.contains(KEY)));
}

#[test]
fn download_statuses_map_to_fixed_codes() {
    let (redirect, refused) = ("download_redirect", "download_refused");
    let unavailable = "download_unavailable";
    for (status, retryable, code) in [
        (301, false, redirect),
        (307, false, redirect),
        (401, false, "download_unauthorized"),
        (403, true, "download_forbidden"),
        (404, true, "link_gone"),
        (410, true, "link_gone"),
        (429, true, unavailable),
        (503, true, unavailable),
        (204, false, refused),
        (206, false, refused),
        (400, false, refused),
    ] {
        let err = status_error(status);
        assert_eq!((err.retryable, err.code), (retryable, code), "{status}");
    }
}
