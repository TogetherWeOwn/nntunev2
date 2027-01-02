use std::{cell::Cell, rc::Rc};

use nntune_music_source::transport::{HttpRequest, HttpResponse, Method, TransportError};
use nntune_music_source::{FetchKind, FetchRequest, HttpMusicSource, HttpTransport, JobState};
use nntune_music_source::{MusicSource, MusicSourceConfig, SourceId};
use nntune_test_music_source::{MusicSourceStub, Request, StubConfig};
use serde_json::json;

use super::{fixtures::block_on, *};

pub(super) const BASE: &str = "https://source.test";
pub(super) const KEY: &str = "nntune-service-key";
pub(super) const T0: u64 = 1_800_000_000;

#[derive(Clone)]
pub(super) struct Wire {
    pub stub: Rc<MusicSourceStub>,
    pub now: Rc<Cell<u64>>,
    pub lag: Rc<Cell<u64>>,
}

impl Wire {
    pub(super) fn new(link_ttl_secs: u64) -> Self {
        let mut config = StubConfig::with_default_catalogue(KEY);
        (config.base_url, config.link_ttl_secs) = (BASE.into(), link_ttl_secs);
        let stub = Rc::new(MusicSourceStub::new(config));
        let (now, lag) = (Rc::new(Cell::new(T0)), Rc::default());
        Self { stub, now, lag }
    }

    pub(super) fn source(&self, key: &str) -> HttpMusicSource<Wire> {
        let config = MusicSourceConfig::from_settings(BASE, key).unwrap();
        HttpMusicSource::new(config, self.clone())
    }

    pub(super) fn call(&self, request: HttpRequest) -> HttpResponse {
        let request = Request {
            method: ["GET", "POST"][usize::from(request.method == Method::Post)].into(),
            url: request.url,
            headers: request.headers,
            body: request.body.unwrap_or_default(),
        };
        self.now.set(self.now.get() + self.lag.get());
        let response = self.stub.handle(&request, self.now.get());
        HttpResponse {
            status: response.status,
            headers: response.headers,
            body: response.body,
        }
    }
}

impl HttpTransport for Wire {
    async fn send(&self, request: HttpRequest, _ms: u32) -> Result<HttpResponse, TransportError> {
        Ok(self.call(request))
    }
    async fn sleep_ms(&self, _ms: u32) {}
}

pub(super) fn pulled(wire: &Wire) -> PulledFile {
    let source = wire.source(KEY);
    let fetch = FetchRequest {
        kind: FetchKind::Track,
        source_id: SourceId::parse("trk-3").unwrap(),
        client_ref: SourceId::parse("r1").unwrap(),
        callback_url: None,
        live: false,
    };
    let job_id = block_on(source.start_fetch(&fetch)).unwrap().job_id;
    wire.now.set(T0 + 60);
    let JobState::Completed { files } = block_on(source.job_status(&job_id)).unwrap().state else {
        panic!("stub job not done");
    };
    let link = block_on(source.signed_link(&job_id, &files[0].file_id, &|| wire.now.get()));
    let file = json!({ "file_id": files[0].file_id.as_str(), "bytes": files[0].bytes, "status": "pending" });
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
    let wire = Wire::new(45);
    let mut file = pulled(&wire);
    let regrant = SourceRegrant(wire.source(KEY));
    let clock = || wire.now.get();
    wire.now.set(T0 + 600);
    let fresh = block_on(regrant.regrant(&file, &clock)).unwrap();
    assert!(fresh.is_usable(clock()) && fresh.url.starts_with(BASE));
    assert!(fresh.expires_at_unix > file.link.expires_at_unix);
    let lapsed = || clock() + 45;
    let err = block_on(regrant.regrant(&file, &lapsed)).unwrap_err();
    assert_eq!((err.retryable, err.code), (true, "link_expired"));
    let overlong = || clock() - 1_000;
    let err = block_on(regrant.regrant(&file, &overlong)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "link_unusable"));
    let revoked = SourceRegrant(wire.source("revoked-key"));
    let err = block_on(revoked.regrant(&file, &clock)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "source_unauthorized"));
    file.file.file_id = "99-99.flac".into();
    let err = block_on(regrant.regrant(&file, &clock)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "source_file_gone"));
    file.source_job_id = "not a job".into();
    let err = block_on(regrant.regrant(&file, &clock)).unwrap_err();
    assert_eq!(err.code, "invalid_source_id");
}

#[test]
fn a_slow_listing_uses_the_receipt_clock() {
    let wire = Wire::new(900);
    let file = pulled(&wire);
    wire.lag.set(100);
    let regrant = SourceRegrant(wire.source(KEY));
    let link = block_on(regrant.regrant(&file, &|| wire.now.get())).unwrap();
    assert_eq!(link.expires_at_unix, T0 + 60 + 100 + 900);
}
