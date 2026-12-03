//! In-process stub of the generic music-source API (wire contract v1).
//!
//! Tests call [`MusicSourceStub::handle`] as their HTTP transport, with the
//! clock injected as `now` (unix seconds). See `README.md` for the contract.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::{json, Value};

/// One fetchable track in the stub catalogue.
#[derive(Clone, Debug)]
pub struct CatalogueTrack {
    pub source_id: String,
    pub album_source_id: String,
    pub isrc: Option<String>,
    pub upc: Option<String>,
    pub artist: String,
    pub title: String,
    pub album: String,
    pub disc_number: u32,
    pub track_number: u32,
    pub duration_ms: u32,
}

/// Synthetic barcode of the default album.
pub const DEFAULT_UPC: &str = "000000026123";

#[derive(Clone, Debug)]
pub struct StubConfig {
    pub api_keys: Vec<String>,
    pub catalogue: Vec<CatalogueTrack>,
}

impl StubConfig {
    /// Album `alb-1` (UPC [`DEFAULT_UPC`], ISRCs ZZNNT2600001-2) plus the
    /// single `trk-3` with only an ISRC. All identifiers are synthetic.
    pub fn with_default_catalogue(api_key: &str) -> Self {
        let rows = [
            (
                "trk-1",
                "alb-1",
                "ZZNNT2600001",
                Some(DEFAULT_UPC),
                "First Light",
                "Stub Album",
                1,
            ),
            (
                "trk-2",
                "alb-1",
                "ZZNNT2600002",
                Some(DEFAULT_UPC),
                "Second Wind",
                "Stub Album",
                2,
            ),
            (
                "trk-3",
                "alb-2",
                "ZZNNT2600003",
                None,
                "Lone Single",
                "Lone Single",
                1,
            ),
        ];
        let catalogue = rows
            .into_iter()
            .map(
                |(id, album_id, isrc, upc, title, album, track)| CatalogueTrack {
                    source_id: id.into(),
                    album_source_id: album_id.into(),
                    isrc: Some(isrc.into()),
                    upc: upc.map(Into::into),
                    artist: "Stub Artist".into(),
                    title: title.into(),
                    album: album.into(),
                    disc_number: 1,
                    track_number: track,
                    duration_ms: 2043,
                },
            )
            .collect();
        Self {
            api_keys: vec![api_key.into()],
            catalogue,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub method: String,
    /// Path plus optional query, e.g. `/v1/search?isrc=X`. A full URL is
    /// also accepted; scheme and authority are ignored.
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// What the stub saw, for assertions (e.g. the key never travels in a URL).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub method: String,
    pub url: String,
    pub authorized: bool,
}

#[derive(Default)]
struct State {
    seen: Vec<Seen>,
}

pub struct MusicSourceStub {
    config: StubConfig,
    state: Mutex<State>,
}

fn error(status: u16, code: &str, message: &str) -> Response {
    respond(status, json!({ "error": code, "message": message }))
}

fn respond(status: u16, body: Value) -> Response {
    Response {
        status,
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: serde_json::to_vec(&body).expect("json serializes"),
    }
}

fn split_url(url: &str) -> (String, BTreeMap<String, String>) {
    let rest = url
        .split_once("://")
        .map_or(url, |(_, r)| r.find('/').map_or("/", |i| &r[i..]));
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let params = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect();
    (path.to_string(), params)
}

/// Form-style percent-decoding on bytes; an escape needs exactly two ASCII
/// hex digits, anything else stays literal.
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = bytes
            .get(i + 1..i + 3)
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (bytes[i], escaped) {
            (b'+', _) => out.push(b' '),
            (b'%', Some(b)) => {
                out.push(b);
                i += 2;
            }
            (b, _) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

impl MusicSourceStub {
    pub fn new(config: StubConfig) -> Self {
        Self {
            config,
            state: Mutex::new(State::default()),
        }
    }

    /// Requests seen so far, oldest first.
    pub fn seen(&self) -> Vec<Seen> {
        self.state.lock().unwrap().seen.clone()
    }

    /// Serve one request at time `now` (unix seconds).
    pub fn handle(&self, request: &Request, _now: u64) -> Response {
        let mut state = self.state.lock().unwrap();
        let (path, query) = split_url(&request.url);
        let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
        let method = request.method.to_ascii_uppercase();
        let key = header(&request.headers, "authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .filter(|k| self.config.api_keys.iter().any(|a| a == k));
        state.seen.push(Seen {
            method: method.clone(),
            url: request.url.clone(),
            authorized: key.is_some(),
        });
        if key.is_none() {
            return error(401, "unauthorized", "missing or unknown API key");
        }
        match (segments.as_slice(), method.as_str()) {
            (["v1", "search"], "GET") => self.search(&query),
            _ => error(404, "not_found", "unknown route"),
        }
    }

    fn search(&self, query: &BTreeMap<String, String>) -> Response {
        let get = |k: &str| query.get(k).filter(|v| !v.is_empty());
        let matches: Box<dyn Fn(&CatalogueTrack) -> bool> = if let Some(isrc) = get("isrc") {
            Box::new(move |t| t.isrc.as_ref() == Some(isrc))
        } else if let Some(upc) = get("upc") {
            Box::new(move |t| t.upc.as_ref() == Some(upc))
        } else if let (Some(artist), Some(title)) = (get("artist"), get("title")) {
            Box::new(move |t| {
                t.artist.eq_ignore_ascii_case(artist) && t.title.eq_ignore_ascii_case(title)
            })
        } else {
            let message = "search needs isrc, upc, or artist and title";
            return error(400, "bad_query", message);
        };
        let results: Vec<Value> = self
            .config
            .catalogue
            .iter()
            .filter(|t| matches(t))
            .map(|t| {
                json!({
                    "source_id": t.source_id, "album_source_id": t.album_source_id, "kind": "track",
                    "isrc": t.isrc, "upc": t.upc, "artist": t.artist, "title": t.title, "album": t.album,
                    "disc_number": t.disc_number, "track_number": t.track_number, "duration_ms": t.duration_ms,
                })
            })
            .collect();
        respond(200, json!({ "results": results }))
    }
}

#[cfg(test)]
mod tests;
