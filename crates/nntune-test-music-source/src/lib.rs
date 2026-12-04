//! In-process stub of the generic music-source API (wire contract v2).
//!
//! Tests call [`MusicSourceStub::handle`] as their HTTP transport, with the
//! clock injected as `now` (unix seconds). See `README.md` for the contract.

mod delivery;
pub mod flac;
mod jobs;

pub use delivery::{callback_signature, Callback};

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
    /// Synthesized FLAC with every metadata field above embedded as a tag.
    pub flac: Vec<u8>,
}

/// Synthetic barcode of the default album.
pub const DEFAULT_UPC: &str = "000000026123";

#[derive(Clone, Debug)]
pub struct StubConfig {
    /// Public base URL used in signed file links (no trailing `/`).
    pub base_url: String,
    pub api_keys: Vec<String>,
    /// Maximum queued + running jobs per key.
    pub concurrency_cap: usize,
    /// Lifetime of signed file links, and the secret that signs them.
    pub link_ttl_secs: u64,
    pub link_secret: Vec<u8>,
    pub catalogue: Vec<CatalogueTrack>,
    /// Seconds after creation at which a job turns `running`, then terminal.
    pub start_after_secs: u64,
    pub complete_after_secs: u64,
    /// Jobs for these source ids end `failed` instead of `completed`.
    pub fail_source_ids: Vec<String>,
}

impl StubConfig {
    /// Album `alb-1` (UPC [`DEFAULT_UPC`], ISRCs ZZNNT2600001-2) plus the
    /// single `trk-3` with only an ISRC. All identifiers are synthetic.
    pub fn with_default_catalogue(api_key: &str) -> Self {
        // (n, album, title, track): track `trk-<n>` has ISRC `ZZNNT260000<n>`;
        // album `alb-1` is "Stub Album" with a UPC, `alb-2` a bare single.
        let rows = [
            (1, 1, "First Light", 1),
            (2, 1, "Second Wind", 2),
            (3, 2, "Lone Single", 1),
        ];
        let catalogue = rows
            .into_iter()
            .map(|(n, album, title, track)| {
                const FRAMES: u32 = 22;
                let (isrc, number) = (format!("ZZNNT260000{n}"), track.to_string());
                let album_name = if album == 1 { "Stub Album" } else { title };
                let mut tags = vec![
                    ("ISRC", isrc.as_str()),
                    ("TITLE", title),
                    ("ARTIST", "Stub Artist"),
                ];
                tags.extend([
                    ("ALBUM", album_name),
                    ("DISCNUMBER", "1"),
                    ("TRACKNUMBER", number.as_str()),
                ]);
                tags.extend((album == 1).then_some(("BARCODE", DEFAULT_UPC)));
                CatalogueTrack {
                    source_id: format!("trk-{n}"),
                    album_source_id: format!("alb-{album}"),
                    flac: flac::tone(220 + 110 * n, FRAMES, &tags),
                    isrc: Some(isrc),
                    upc: (album == 1).then(|| DEFAULT_UPC.into()),
                    artist: "Stub Artist".into(),
                    title: title.into(),
                    album: album_name.into(),
                    disc_number: 1,
                    track_number: track,
                    duration_ms: flac::duration_ms(FRAMES),
                }
            })
            .collect();
        Self {
            base_url: "https://music.example.com".into(),
            api_keys: vec![api_key.into()],
            concurrency_cap: 1,
            link_ttl_secs: 300,
            link_secret: b"stub-link-secret".to_vec(),
            catalogue,
            start_after_secs: 1,
            complete_after_secs: 3,
            fail_source_ids: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub method: String,
    /// Path plus optional query, e.g. `/v1/match?isrc=X`. A full URL is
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
    jobs: Vec<jobs::Job>,
}

pub struct MusicSourceStub {
    config: StubConfig,
    state: Mutex<State>,
}

fn error(status: u16, code: &str, message: &str) -> Response {
    let mut response = respond(status, json!({ "error": code, "message": message }));
    if status == 429 {
        response.headers.push(("Retry-After".into(), "5".into()));
    }
    response
}

fn respond(status: u16, body: Value) -> Response {
    Response {
        status,
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: serde_json::to_vec(&body).expect("json serializes"),
    }
}

fn split_url(url: &str) -> (String, BTreeMap<String, String>) {
    // Only an absolute URL (no leading `/`) carries a scheme and authority;
    // `://` inside a query value must not be mistaken for one.
    let rest = match url.split_once("://") {
        Some((_, r)) if !url.starts_with('/') => r.find('/').map_or("/", |i| &r[i..]),
        _ => url,
    };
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
    /// Panics unless links sit on a public `https://` DNS name with no port
    /// or path and live 1 to 300 seconds. That is stricter than the client,
    /// which also accepts public IPs, ports and base paths.
    pub fn new(config: StubConfig) -> Self {
        // A DNS name of 2+ letter-digit-hyphen labels with an alphabetic TLD,
        // so no path, port, userinfo, IP literal or single-label host.
        let host = config.base_url.strip_prefix("https://").unwrap_or_default();
        let labels: Vec<&str> = host.split('.').collect();
        let ldh = |l: &&str| {
            (1..=63).contains(&l.len())
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
        };
        let tld = labels
            .last()
            .is_some_and(|l| l.starts_with(|c: char| c.is_ascii_alphabetic()));
        assert!(
            host.len() <= 253 && labels.len() >= 2 && labels.iter().all(ldh) && tld,
            "base_url must be https:// on a public DNS name with no path"
        );
        assert!(
            (1..=300).contains(&config.link_ttl_secs),
            "link_ttl_secs must be 1..=300"
        );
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
    pub fn handle(&self, request: &Request, now: u64) -> Response {
        let mut state = self.state.lock().unwrap();
        let (path, query) = split_url(&request.url);
        let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
        let method = request.method.to_ascii_uppercase();
        let key = header(&request.headers, "authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .filter(|k| self.config.api_keys.iter().any(|a| a == k))
            .map(str::to_string);
        state.seen.push(Seen {
            method: method.clone(),
            url: request.url.clone(),
            authorized: key.is_some(),
        });
        if let (["v1", "files", file_id], "GET") = (segments.as_slice(), method.as_str()) {
            return self.file(&state, file_id, &query, now);
        }
        let Some(key) = key else {
            return error(401, "unauthorized", "missing or unknown API key");
        };
        match (segments.as_slice(), method.as_str()) {
            (["v1", "match"], "GET") => self.search(&query),
            (["v1", "jobs"], "POST") => self.create_job(&mut state, &key, request, now),
            (["v1", "jobs", id], "GET") => match self.find(&state, &key, id) {
                Some(job) => respond(200, self.job_json(job, now)),
                None => error(404, "not_found", "unknown job"),
            },
            (["v1", "jobs", id, "files", file_id, "link"], "POST") => {
                self.link(&state, &key, id, file_id, now)
            }
            _ => error(404, "not_found", "unknown route"),
        }
    }

    fn search(&self, query: &BTreeMap<String, String>) -> Response {
        let get = |k: &str| query.get(k).filter(|v| !v.is_empty());
        let limit = match query.get("limit").map(|l| l.parse::<usize>()) {
            None => 10,
            Some(Ok(l)) if (1..=50).contains(&l) => l,
            Some(_) => return error(400, "invalid_pagination", "limit must be 1..=50"),
        };
        let matches: Box<dyn Fn(&CatalogueTrack) -> bool> = if let Some(isrc) = get("isrc") {
            Box::new(move |t| t.isrc.as_ref() == Some(isrc))
        } else if let Some(upc) = get("upc") {
            Box::new(move |t| t.upc.as_ref() == Some(upc))
        } else if let (Some(artist), Some(title)) = (get("artist"), get("title")) {
            Box::new(move |t| {
                t.artist.eq_ignore_ascii_case(artist) && t.title.eq_ignore_ascii_case(title)
            })
        } else {
            let message = "match needs isrc, upc, or artist and title";
            return error(400, "invalid_match_query", message);
        };
        let items: Vec<Value> = self
            .config
            .catalogue
            .iter()
            .filter(|t| matches(t))
            .take(limit)
            .map(|t| {
                json!({
                    "track_id": t.source_id, "isrc": t.isrc, "upc": t.upc, "title": t.title,
                    "version": null, "artists": [{ "name": t.artist }],
                    "album": { "id": t.album_source_id, "title": t.album },
                    "disc_number": t.disc_number, "track_number": t.track_number,
                    "duration": (u64::from(t.duration_ms) + 500) / 1_000,
                })
            })
            .collect();
        respond(200, json!({ "items": items }))
    }
}

#[cfg(test)]
mod tests;
