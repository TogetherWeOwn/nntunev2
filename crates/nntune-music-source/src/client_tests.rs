use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use super::*;

pub(crate) const KEY: &str = "test-key-1";

pub(crate) type Reply = Result<HttpResponse, TransportError>;

#[derive(Default)]
pub(crate) struct Script {
    replies: RefCell<VecDeque<Reply>>,
    pub(crate) sent: RefCell<Vec<HttpRequest>>,
    pub(crate) slept: RefCell<Vec<u32>>,
}

impl HttpTransport for &Script {
    async fn send(&self, request: HttpRequest, _timeout_ms: u32) -> Reply {
        self.sent.borrow_mut().push(request);
        self.replies.borrow_mut().pop_front().expect("unscripted")
    }
    async fn sleep_ms(&self, ms: u32) {
        self.slept.borrow_mut().push(ms);
    }
}

pub(crate) fn reply(status: u16, body: &str) -> Reply {
    let headers = vec![("retry-after".into(), "7".into())];
    let body = body.as_bytes().to_vec();
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

pub(crate) fn script(replies: Vec<Reply>) -> Script {
    let replies = RefCell::new(replies.into());
    Script {
        replies,
        ..Default::default()
    }
}

pub(crate) fn client(s: &Script) -> HttpMusicSource<&Script> {
    let base = "https://music.example.com/api/";
    HttpMusicSource::new(MusicSourceConfig::from_settings(base, KEY).unwrap(), s)
}

pub(crate) fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("scripted futures never pend"),
    }
}

fn get(s: &Script) -> Result<serde_json::Value, MusicSourceError> {
    let c = client(s);
    run(c.call(c.request(Method::Get, "/v1/jobs/j1")))
}

#[test]
fn requests_carry_the_key_and_base_url() {
    let s = script(vec![]);
    let req = client(&s).request(Method::Get, "/v1/x");
    assert_eq!(req.url, "https://music.example.com/api/v1/x");
    let auth = ("Authorization".to_owned(), format!("Bearer {KEY}"));
    assert!(req.headers.contains(&auth));
}

#[test]
fn transient_failures_retry_with_backoff_then_give_up() {
    use crate::{MusicSource, SearchQuery};

    let failures = || {
        script(vec![
            Err(TransportError::Timeout),
            reply(503, ""),
            reply(502, ""),
        ])
    };
    let s = failures();
    assert_eq!(get(&s), Err(MusicSourceError::Server { status: 502 }));
    assert_eq!(s.sent.borrow().len(), 3);
    assert_eq!(*s.slept.borrow(), vec![500, 1_000]);

    let s = failures();
    let query = SearchQuery::artist_title("AC/DC", "Thunder").unwrap();
    let err = run(client(&s).search(&query)).unwrap_err();
    assert_eq!(err, MusicSourceError::Server { status: 502 });
    assert_eq!(*s.slept.borrow(), vec![500, 1_000]);
    let sent = s.sent.borrow();
    assert_eq!(sent.len(), 3);
    for request in sent.iter() {
        assert_eq!(request.method, Method::Get);
        assert_eq!(
            request.url,
            "https://music.example.com/api/v1/match?artist=AC%2FDC&title=Thunder&limit=50"
        );
    }

    let big = "x".repeat(MAX_RESPONSE_BYTES + 1);
    let s = script(vec![reply(503, &big), reply(429, &big)]);
    assert_eq!(
        get(&s),
        Err(MusicSourceError::RateLimited {
            retry_after_s: Some(7)
        })
    );
    assert_eq!(
        s.sent.borrow().len(),
        2,
        "an oversized 503 is still retried"
    );

    let s = script(vec![Err(TransportError::Network), reply(200, "{}")]);
    assert_eq!(get(&s), Ok(serde_json::json!({})));
}

#[test]
fn call_once_never_retries() {
    let s = script(vec![Err(TransportError::Timeout)]);
    let c = client(&s);
    let res: Result<serde_json::Value, _> = run(c.call_once(c.request(Method::Post, "/v1/x")));
    assert_eq!(res, Err(MusicSourceError::Timeout));
    assert_eq!(s.sent.borrow().len(), 1);
}

#[test]
fn caps_auth_and_bad_bodies_are_not_retried() {
    use MusicSourceError::*;
    let big = "x".repeat(MAX_RESPONSE_BYTES + 1);
    #[rustfmt::skip]
    let cases = [
        (reply(429, r#"{"error":"jobs_in_flight_limit"}"#), ConcurrencyCapReached { retry_after_s: Some(7) }),
        (reply(429, "{}"), RateLimited { retry_after_s: Some(7) }),
        (reply(401, ""), Unauthorized),
        (reply(403, ""), Unauthorized),
        (reply(404, ""), NotFound),
        (reply(400, ""), BadRequest),
        (reply(422, r#"{"error":"no_streamable_tracks"}"#), BadRequest),
        (reply(200, "not json"), BadResponse("invalid JSON")),
        (reply(200, &big), BadResponse("response too large")),
        (reply(302, ""), Server { status: 302 }),
        (reply(409, ""), Server { status: 409 }),
        (reply(501, ""), Server { status: 501 }),
    ];
    for (r, want) in cases {
        let s = script(vec![r]);
        assert_eq!(get(&s), Err(want.clone()), "{want:?}");
        assert_eq!(s.sent.borrow().len(), 1);
    }
}

#[test]
fn query_values_are_percent_encoded() {
    assert_eq!(encode("AC/DC & co?"), "AC%2FDC%20%26%20co%3F");
    assert_eq!(encode("Ü-._~"), "%C3%9C-._~");
}
