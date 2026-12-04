//! Request dispatch: path → auth → endpoint → wire bytes.
//!
//! `SubsonicApp<S: Library>` is transport-free so the same code serves the
//! Cloudflare worker shell, native tests, and the golden fixture suite.
//! Mutations go through `RefCell` so `handle` stays `&self`.

use crate::auth::{authenticate, AuthStore, Credentials, Identity};
use crate::capped_render::{self, Format};
use crate::endpoints::{handle_endpoint, public_endpoint, EndpointResult, Params};
use crate::envelope::{
    error_document, is_valid_jsonp_callback, ok_document, render_json, render_jsonp, render_xml,
    JSONP_CONTENT_TYPE, JSON_CONTENT_TYPE, XML_CONTENT_TYPE,
};
use crate::staging_rejection::{fixed_staging_rejection, RejectionFormat, StagingRejection};

/// v1 `MergeFormPostParams::MAX_BODY_BYTES`: a POST body over 10 MB is
/// refused with error 10 before any parsing — its parameters cannot be
/// trusted, so nothing downstream may act on a prefix of them.
pub const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;
/// Serialized response body ceiling for production mode (256 KiB), matching
/// the staging bounded document ceiling. Oversized responses fail closed before
/// allocating the response buffer.
pub const MAX_PRODUCTION_RESPONSE_BYTES: usize = 256 * 1024;
use crate::library::Library;
use crate::routes::{route_request, Route};
use std::cell::RefCell;

/// Plain HTTP response produced for one Subsonic request.
#[derive(Clone, Debug, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn document(status: u16, content_type: &str, body: Vec<u8>) -> HttpResponse {
        HttpResponse {
            status,
            content_type: content_type.to_string(),
            body,
        }
    }
}

pub struct SubsonicApp<S> {
    store: RefCell<S>,
    production: bool,
}

impl<S> SubsonicApp<S> {
    /// Legacy protocol behaviour for the golden fixtures, not a production mount.
    pub fn new(store: S) -> SubsonicApp<S> {
        SubsonicApp {
            store: RefCell::new(store),
            production: false,
        }
    }

    /// Launch policy (ADR 0006): no password auth or offline downloads.
    /// Production audio must be dispatched by the async worker adapter through
    /// the shared playback gate, never through the fixture `Library::audio` seam.
    pub fn production(store: S) -> SubsonicApp<S> {
        SubsonicApp {
            store: RefCell::new(store),
            production: true,
        }
    }

    /// Handle one request. `method` is accepted as GET or POST (v1 registers
    /// both on every route); `path` is the URL path, `query` the raw query
    /// string without `?`, `body` the raw POST form body (empty for GET).
    /// For POST, body pairs are merged after query pairs (v1 reads params
    /// with `$request->input()`, query plus form body); query wins on
    /// duplicates since `Params::get` returns the first value.
    pub fn handle(&self, method: &str, path: &str, query: &str, body: &str) -> HttpResponse
    where
        S: Library,
    {
        self.handle_with(method, path, query, body, |name, params| {
            let mut store = self.store.borrow_mut();
            match authenticate_params(&*store, params) {
                Ok(identity) => {
                    handle_endpoint(&mut *store, &identity, name, params, !self.production)
                }
                Err(result) => result,
            }
        })
    }

    fn handle_with(
        &self,
        method: &str,
        path: &str,
        query: &str,
        body: &str,
        serve_protected: impl FnOnce(&str, &Params) -> EndpointResult,
    ) -> HttpResponse {
        // v1 caps the body before routing or auth: only the query string is
        // parsed for `f`, since body parameters are untrusted past the cap.
        if method == "POST" && body.len() > MAX_BODY_BYTES {
            return oversized_body_response(query);
        }
        let parse = || Params::parse(&Self::merge_query(method, query, body));
        match route_request(method, path) {
            Route::Unknown => HttpResponse::document(404, "text/plain", b"Not Found".to_vec()),
            Route::Hls => HttpResponse::document(410, "text/plain", b"Gone".to_vec()),
            Route::Unsupported(op) => {
                let params = parse();
                let doc = error_document(
                    crate::envelope::code::GENERIC,
                    &format!("The {op} operation is not supported by this server."),
                );
                self.render(&params, &doc)
            }
            // Public per the OpenSubsonic spec: body merge and cap apply,
            // authentication is skipped (v1 serves it outside the auth group).
            Route::PublicEndpoint(name) => self.render_endpoint(&parse(), public_endpoint(name)),
            Route::Endpoint(name) => {
                let params = parse();
                // Presence, not the winning value: an empty or duplicate p=
                // must not be rescued by valid credentials in another field.
                if self.production && !params.get_all("p").is_empty() {
                    return self.render(
                        &params,
                        &error_document(
                            crate::envelope::code::UNSUPPORTED_AUTH,
                            "Provided authentication mechanism not supported.",
                        ),
                    );
                }
                self.render_endpoint(&params, serve_protected(name, &params))
            }
        }
    }

    fn render_endpoint(&self, params: &Params, result: EndpointResult) -> HttpResponse {
        match result {
            EndpointResult::Doc(payload) => self.render(params, &ok_document(payload)),
            EndpointResult::Err(error_code, message) => {
                self.render(params, &error_document(error_code, &message))
            }
            EndpointResult::Binary { content_type, body } => {
                if self.production && body.len() > MAX_PRODUCTION_RESPONSE_BYTES {
                    return Self::fixed_rejection(
                        StagingRejection::RequestOrDocumentTooLarge,
                        params.get("f"),
                    );
                }
                HttpResponse::document(200, &content_type, body)
            }
        }
    }

    fn merge_query(method: &str, query: &str, body: &str) -> String {
        if method == "POST" && !body.is_empty() {
            if query.is_empty() {
                body.to_string()
            } else {
                format!("{query}&{body}")
            }
        } else {
            query.to_string()
        }
    }

    fn render(&self, params: &Params, doc: &crate::value::Value) -> HttpResponse {
        let selector = params.get("f");
        if !matches!(selector, Some("json" | "jsonp")) && !doc.has_valid_xml_text() {
            return Self::fixed_rejection(StagingRejection::Unavailable, selector);
        }
        if self.production {
            return Self::render_bounded(params, doc, MAX_PRODUCTION_RESPONSE_BYTES);
        }
        match selector {
            Some("json") => HttpResponse::document(200, JSON_CONTENT_TYPE, render_json(doc)),
            Some("jsonp") => {
                let callback = params.get("callback");
                let (body, content_type) = render_jsonp(doc, callback);
                HttpResponse::document(200, content_type, body)
            }
            _ => HttpResponse::document(200, XML_CONTENT_TYPE, render_xml(doc)),
        }
    }

    fn render_bounded(params: &Params, doc: &crate::value::Value, limit: usize) -> HttpResponse {
        let selector = params.get("f");
        let (format, content_type) = match selector {
            Some("json") => (Format::Json, JSON_CONTENT_TYPE),
            Some("jsonp") => match params.get("callback") {
                Some(cb) if is_valid_jsonp_callback(cb) => (Format::Jsonp(cb), JSONP_CONTENT_TYPE),
                _ => {
                    let (body, content_type) = render_jsonp(doc, None);
                    return HttpResponse::document(200, content_type, body);
                }
            },
            _ => (Format::Xml, XML_CONTENT_TYPE),
        };
        let too_large =
            || Self::fixed_rejection(StagingRejection::RequestOrDocumentTooLarge, selector);
        let Ok(len) = capped_render::encoded_len(doc, format, limit) else {
            return too_large();
        };
        let mut body = Vec::new();
        if body.try_reserve_exact(len).is_err() {
            return too_large();
        }
        body.resize(len, 0);
        match capped_render::render_into(doc, format, &mut body) {
            Ok(written) if written == len => HttpResponse::document(200, content_type, body),
            _ => too_large(),
        }
    }

    fn fixed_rejection(rejection: StagingRejection, selector: Option<&str>) -> HttpResponse {
        let format = RejectionFormat::from_safe_selector(selector);
        let fixed = fixed_staging_rejection(rejection, format);
        HttpResponse::document(fixed.status, fixed.content_type, fixed.body.to_vec())
    }
}

fn authenticate_params(
    store: &impl AuthStore,
    params: &Params,
) -> Result<Identity, EndpointResult> {
    let credentials = Credentials::from_params(|key| params.get(key).map(str::to_owned));
    authenticate(store, &credentials).map_err(|(code, message)| EndpointResult::Err(code, message))
}

struct NoAccounts;

impl AuthStore for NoAccounts {
    fn verify_api_key(&self, _: &str) -> Option<Identity> {
        None
    }

    fn verify_password(&self, _: &str, _: &str) -> Option<Identity> {
        None
    }

    fn verify_token(&self, _: &str, _: &str, _: &str) -> Option<Identity> {
        None
    }
}

/// Serve the public capability endpoint and protocol refusals when the
/// authenticated Subsonic mount is disabled.
pub fn disabled_mount_response(method: &str, path: &str, query: &str, body: &str) -> HttpResponse {
    SubsonicApp::production(NoAccounts).handle_with(method, path, query, body, |_, params| {
        match authenticate_params(&NoAccounts, params) {
            Err(result) => result,
            Ok(_) => EndpointResult::Err(
                crate::envelope::code::WRONG_CREDENTIALS,
                "Wrong username or password.".to_string(),
            ),
        }
    })
}

/// Error-10 document for an over-cap POST body, answered without touching
/// the store. The worker shell calls this on the `Content-Length` fast path
/// (before buffering the body); `handle` calls it on the actual byte length.
pub fn oversized_body_response(query: &str) -> HttpResponse {
    body_error_response(query, "POST body exceeds the 10 MB limit.")
}

/// A failed or invalid form-body read must not dispatch partial parameters.
/// Like the size cap, use only query parameters to select the error envelope.
pub fn unreadable_body_response(query: &str) -> HttpResponse {
    body_error_response(query, "Unable to read request body.")
}

/// Extract only error-envelope selectors, with a fixed work and allocation budget.
/// If either source exceeds the scan budget, fall back to XML rather than
/// trusting a prefix that could hide an earlier selector in the query.
/// Oversized selector values remain present but invalid, preserving first-wins.
pub fn bounded_error_params(query: &str, body: &str) -> String {
    const MAX_SOURCE: usize = 256 * 1024;
    const MAX_PAIRS: usize = 1024;
    let mut format = None;
    let mut callback = None;
    for source in [query, body] {
        if source.len() > MAX_SOURCE {
            return String::new();
        }
        let mut count = 0;
        for part in source.split('&').filter(|part| !part.is_empty()) {
            count += 1;
            if count > MAX_PAIRS {
                return String::new();
            }
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            // An encoded selector name is at most three bytes per ASCII byte.
            if key.len() > 24 {
                continue;
            }
            match crate::endpoints::decode(key).as_str() {
                "f" if format.is_none() => {
                    format = Some(if value.len() <= 15 { value } else { "" });
                }
                "callback" if callback.is_none() => {
                    callback = Some(if value.len() <= 384 { value } else { "" });
                }
                _ => {}
            }
        }
    }
    let mut result = String::new();
    if let Some(value) = format {
        result.push_str("f=");
        result.push_str(value);
    }
    if let Some(value) = callback {
        if !result.is_empty() {
            result.push('&');
        }
        result.push_str("callback=");
        result.push_str(value);
    }
    result
}

fn body_error_response(query: &str, message: &str) -> HttpResponse {
    let params = Params::parse(&bounded_error_params(query, ""));
    let doc = error_document(crate::envelope::code::REQUIRED_PARAM_MISSING, message);
    match params.get("f") {
        Some("json") => HttpResponse::document(200, JSON_CONTENT_TYPE, render_json(&doc)),
        Some("jsonp") => {
            let (body, content_type) = render_jsonp(&doc, params.get("callback"));
            HttpResponse::document(200, content_type, body)
        }
        _ => HttpResponse::document(200, XML_CONTENT_TYPE, render_xml(&doc)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::MemStore;

    fn get(app: &SubsonicApp<MemStore>, path: &str, query: &str) -> HttpResponse {
        app.handle("GET", path, query, "")
    }

    #[test]
    fn body_fault_selection_is_bounded_and_first_wins() {
        assert_eq!(
            unreadable_body_response("%66=json").content_type,
            JSON_CONTENT_TYPE
        );
        assert_eq!(
            oversized_body_response("f=xml&f=json").content_type,
            XML_CONTENT_TYPE
        );
        assert_eq!(
            unreadable_body_response(&format!("f=json&x={}", "a".repeat(256 * 1024))).content_type,
            XML_CONTENT_TYPE
        );
        assert_eq!(
            unreadable_body_response(&format!("f=json&{}", vec!["x"; 1024].join("&"))).content_type,
            XML_CONTENT_TYPE
        );
        let response =
            unreadable_body_response(&format!("f=jsonp&callback={}&callback=ok", "a".repeat(385)));
        assert_eq!(response.content_type, JSON_CONTENT_TYPE);
        assert!(String::from_utf8(response.body)
            .unwrap()
            .contains("\"code\":10"));
    }

    #[test]
    fn post_behaves_like_get() {
        let app = SubsonicApp::new(MemStore::seeded());
        let key = "apiKey=test-key-1&v=1.16.1&c=t";
        assert_eq!(
            app.handle("POST", "/rest/ping", key, ""),
            get(&app, "/rest/ping", key)
        );
    }

    #[test]
    fn post_form_body_authenticates_like_query() {
        let app = SubsonicApp::new(MemStore::seeded());
        // Credentials entirely in the POST form body (v1 `$request->input()`).
        let res = app.handle("POST", "/rest/ping", "v=1.16.1&c=t", "apiKey=test-key-1");
        assert_eq!(res.status, 200);
        assert!(String::from_utf8(res.body)
            .unwrap()
            .contains("status=\"ok\""));
        // Query wins on duplicates; body-only password auth works too.
        let res = app.handle("POST", "/rest/ping", "v=1.16.1&c=t", "u=test&p=test-pass");
        assert!(String::from_utf8(res.body)
            .unwrap()
            .contains("status=\"ok\""));
    }

    #[test]
    fn production_refuses_password_presence_in_query_or_form() {
        let app = SubsonicApp::production(MemStore::seeded());
        for password in [
            "p=test-pass",
            "p=enc:746573742d70617373",
            "p=",
            "p=&p=test-pass",
            "%70=test-pass",
        ] {
            for method in ["GET", "POST"] {
                for in_body in [false, true] {
                    if in_body && method == "GET" {
                        continue;
                    }
                    let query = if in_body {
                        "apiKey=test-key-1&f=json".to_string()
                    } else {
                        format!("apiKey=test-key-1&f=json&{password}")
                    };
                    let body = if in_body { password } else { "" };
                    let res = app.handle(method, "/rest/ping.view", &query, body);
                    assert_eq!(res.status, 200);
                    let text = String::from_utf8(res.body).unwrap();
                    assert!(text.contains("\"code\":42"), "{method}: {text}");
                    assert!(!text.contains("test-pass"));
                }
            }
        }
    }

    #[test]
    fn production_keeps_key_token_and_conflict_semantics() {
        let app = SubsonicApp::production(MemStore::seeded());
        let salted = crate::auth::md5_hex(b"test-passabc");
        for query in [
            "apiKey=test-key-1".to_string(),
            format!("u=test&t={salted}&s=abc"),
        ] {
            let res = get(&app, "/rest/ping", &query);
            assert!(String::from_utf8(res.body)
                .unwrap()
                .contains("status=\"ok\""));
        }
        for (query, code) in [
            ("apiKey=wrong", 44),
            ("apiKey=test-key-1&u=test", 43),
            ("u=test&t=token", 10),
            ("u=test&t=wrong&s=abc", 40),
        ] {
            let res = get(&app, "/rest/ping", query);
            assert!(String::from_utf8(res.body)
                .unwrap()
                .contains(&format!("code=\"{code}\"")));
        }
    }

    #[test]
    fn production_never_serves_fixture_audio_or_offers_downloads() {
        let app = SubsonicApp::production(MemStore::seeded());
        for (endpoint, code) in [("download", 0), ("stream", 70)] {
            for method in ["GET", "POST"] {
                let res = app.handle(
                    method,
                    &format!("/rest/{endpoint}.view"),
                    "apiKey=test-key-1&f=json&id=so-1&format=mp3&maxBitRate=128",
                    "",
                );
                assert_eq!(res.status, 200);
                assert_eq!(res.content_type, JSON_CONTENT_TYPE);
                assert!(String::from_utf8(res.body)
                    .unwrap()
                    .contains(&format!("\"code\":{code}")));
            }
        }
        let res = get(
            &app,
            "/rest/getUser",
            "apiKey=test-key-1&username=test&f=json",
        );
        assert!(String::from_utf8(res.body)
            .unwrap()
            .contains("\"downloadRole\":false"));
        // The legacy fixture contract remains available only outside launch mode.
        let legacy = SubsonicApp::new(MemStore::seeded());
        let res = get(&legacy, "/rest/download", "apiKey=test-key-1&id=so-1");
        assert_eq!(res.body, crate::library::DEMO_AUDIO);
    }

    #[test]
    fn production_stream_refuses_every_format_without_a_source() {
        let app = SubsonicApp::production(MemStore::seeded());
        let missing = get(&app, "/rest/stream", "apiKey=test-key-1&id=unknown&f=json");
        assert_eq!(missing.status, 200);
        assert_eq!(missing.content_type, JSON_CONTENT_TYPE);
        assert!(std::str::from_utf8(&missing.body)
            .unwrap()
            .contains("\"code\":70"));
        for format in ["", "&format=flac", "&format=raw", "&format=mp3"] {
            let query = format!("apiKey=test-key-1&id=so-1&f=json{format}");
            let response = get(&app, "/rest/stream", &query);
            assert_eq!(response, missing);
        }
    }

    #[test]
    fn production_cover_art_refuses_fixture_bytes_for_every_account() {
        let seed = MemStore::seeded();
        let mut songs = seed.all_songs();
        songs[0].cover_art = "coverart:al-1".into();
        let fixture = MemStore::empty_with_test_auth().with_catalogue(
            seed.artists(),
            seed.all_albums(),
            songs,
        );
        let app = SubsonicApp::production(fixture.clone());
        let legacy = SubsonicApp::new(fixture);
        let path = "/rest/getCoverArt.view";
        let known = ["coverart:al-1", "al-1"];
        for id in known {
            let served = get(&legacy, path, &format!("apiKey=test-key-1&id={id}"));
            assert_eq!(served.body, crate::library::PLACEHOLDER_PNG);
        }

        for key in ["test-key-1", "other-key-1", "admin-key-1"] {
            let response = |id| get(&app, path, &format!("apiKey={key}&id={id}&f=json"));
            let unknown = response("unknown");
            assert_eq!(unknown.status, 200);
            assert_eq!(unknown.content_type, JSON_CONTENT_TYPE);
            assert!(std::str::from_utf8(&unknown.body)
                .unwrap()
                .contains("\"code\":70"));
            for id in known {
                assert_eq!(response(id), unknown);
            }
        }
    }

    #[test]
    fn production_empty_mount_never_accepts_fixture_credentials() {
        let app = SubsonicApp::production(MemStore::empty());
        let res = get(&app, "/rest/ping", "apiKey=test-key-1&f=json");
        assert!(String::from_utf8(res.body).unwrap().contains("\"code\":44"));
        let res = get(&app, "/rest/getOpenSubsonicExtensions", "f=json");
        assert!(String::from_utf8(res.body)
            .unwrap()
            .contains("\"status\":\"ok\""));
    }

    #[test]
    fn disabled_mount_preserves_empty_production_wire_responses() {
        let previous = SubsonicApp::production(MemStore::empty());
        for (method, path, query, body) in [
            ("GET", "/rest/ping", "", ""),
            (
                "GET",
                "/rest/getArtists.view",
                "apiKey=test-key-1&f=json",
                "",
            ),
            ("GET", "/rest/stream", "apiKey=&u=test&f=json", ""),
            ("GET", "/rest/ping", "u=test&t=test-token&f=json", ""),
            ("GET", "/rest/ping", "u=test&t=test-token&s=test-salt", ""),
            ("POST", "/rest/ping", "apiKey=test-key-1&f=json", "p="),
            ("POST", "/rest/ping", "f=json", "f=xml&apiKey=test-key-1"),
            (
                "POST",
                "/rest/getOpenSubsonicExtensions.view",
                "",
                "f=jsonp&callback=extensions&p=",
            ),
            (
                "POST",
                "/rest/getOpenSubsonicExtensions",
                "f=jsonp",
                "callback=bad%28",
            ),
            ("GET", "/rest/jukeboxControl", "f=json", ""),
            ("GET", "/rest/hls.m3u8", "", ""),
            ("GET", "/rest/unknown", "", ""),
            ("PUT", "/rest/getOpenSubsonicExtensions", "", ""),
        ] {
            assert_eq!(
                disabled_mount_response(method, path, query, body),
                previous.handle(method, path, query, body),
                "{method} {path}?{query}"
            );
        }
    }

    #[test]
    fn password_and_token_auth_work() {
        let app = SubsonicApp::new(MemStore::seeded());
        let res = get(&app, "/rest/ping", "u=test&p=test-pass&v=1.16.1&c=t");
        assert_eq!(res.status, 200);
        assert!(String::from_utf8(res.body)
            .unwrap()
            .contains("status=\"ok\""));
        let salted = crate::auth::md5_hex(b"test-passabc");
        let res = get(
            &app,
            "/rest/ping",
            &format!("u=test&t={salted}&s=abc&v=1.16.1&c=t"),
        );
        assert_eq!(res.status, 200);
        assert!(String::from_utf8(res.body)
            .unwrap()
            .contains("status=\"ok\""));
    }

    #[test]
    fn production_response_ceiling_fails_closed_at_exact_boundary() {
        let seeded = MemStore::seeded();
        let template = seeded.song("so-1").unwrap();
        let album_app = |extra: usize| {
            let songs = (0..256)
                .map(|i| {
                    let mut song = template.clone();
                    song.id = format!("so-canary-{i}");
                    let pad = "x".repeat(extra / 256 + usize::from(i < extra % 256));
                    song.title = format!("<&>\"{pad}");
                    song
                })
                .collect();
            let store = MemStore::empty_with_test_auth().with_catalogue(
                seeded.artists(),
                seeded.all_albums(),
                songs,
            );
            SubsonicApp::production(store)
        };
        let base = album_app(0);
        for (sel, ok_ct, err_ct) in [
            ("f=json", JSON_CONTENT_TYPE, JSON_CONTENT_TYPE),
            ("f=xml", XML_CONTENT_TYPE, XML_CONTENT_TYPE),
            (
                "f=jsonp&callback=safe.cb",
                JSONP_CONTENT_TYPE,
                JSON_CONTENT_TYPE,
            ),
        ] {
            let q = format!("apiKey=test-key-1&id=al-1&{sel}");
            let delta = MAX_PRODUCTION_RESPONSE_BYTES - get(&base, "/rest/getAlbum", &q).body.len();
            let ok = get(&album_app(delta), "/rest/getAlbum", &q);
            assert!(ok.status == 200 && ok.content_type == ok_ct);
            assert_eq!(ok.body.len(), MAX_PRODUCTION_RESPONSE_BYTES);
            let over_app = album_app(delta + 1);
            let over = get(&over_app, "/rest/getAlbum", &q);
            let txt = String::from_utf8(over.body).unwrap();
            assert!(over.status == 413 && over.content_type == err_ct && txt.len() <= 1024);
            assert!(txt.contains("too large") && !txt.starts_with("/**/"));
            for s in ["safe.cb", "Test Artist", "Test Album", "al-1", "so-canary"] {
                assert!(!txt.contains(s), "{sel} leaked {s}");
            }
            if sel.starts_with("f=jsonp") {
                let bad = get(
                    &over_app,
                    "/rest/getAlbum",
                    "apiKey=test-key-1&id=al-1&f=jsonp&callback=bad()",
                );
                let txt = String::from_utf8(bad.body).unwrap();
                assert!(bad.status == 200 && bad.content_type == JSON_CONTENT_TYPE);
                assert!(
                    txt.contains("\"code\":10") && !txt.contains("bad()") && !txt.contains("Test")
                );
            }
        }
        let bin = base.render_endpoint(
            &Params::parse("f=json"),
            EndpointResult::Binary {
                content_type: "image/png".into(),
                body: vec![0u8; MAX_PRODUCTION_RESPONSE_BYTES + 1],
            },
        );
        assert!(
            bin.status == 413 && bin.content_type == JSON_CONTENT_TYPE && bin.body.len() <= 1024
        );
    }

    #[test]
    fn production_invalid_or_missing_credentials_refuse_without_leaking_catalogue() {
        let app = SubsonicApp::production(MemStore::seeded());
        let bad_creds = [
            ("", 40),
            ("apiKey=wrong-synth-key", 44),
            ("u=test&t=00000000000000000000000000000000&s=abc", 40),
            ("u=test&t=00000000000000000000000000000000", 10),
            ("apiKey=test-key-1&u=test", 43),
            ("u=test&p=test-pass", 42),
            ("apiKey=test-key-1&p=", 42),
        ];
        let leaked = |txt: &str| {
            [
                "Test ",
                "ar-1",
                "al-1",
                "so-1",
                "La la",
                "wrong-synth",
                "test-pass",
                "test-key-1",
            ]
            .iter()
            .any(|c| txt.contains(c))
        };
        for (path, extra) in [
            ("/rest/getArtists", ""),
            ("/rest/getAlbum", "id=al-1"),
            ("/rest/getSong", "id=so-1"),
            ("/rest/getAlbumList2", "type=newest"),
            ("/rest/search3", "query=Test"),
            ("/rest/getLyrics", "artist=Test+Artist&title=Test+Song"),
        ] {
            for (creds, code) in bad_creds {
                for (m, sel, j) in [
                    ("GET", "f=json", true),
                    ("POST", "f=xml", false),
                    ("GET", "f=jsonp&callback=safe.cb", true),
                ] {
                    let q = if m == "POST" {
                        format!("{sel}&{extra}")
                    } else {
                        format!("{sel}&{creds}&{extra}")
                    };
                    let res = app.handle(m, path, &q, if m == "POST" { creds } else { "" });
                    let txt = String::from_utf8(res.body).unwrap();
                    let n = if j {
                        format!("\"code\":{code}")
                    } else {
                        format!("code=\"{code}\"")
                    };
                    assert!(
                        res.status == 200 && txt.contains(&n) && !leaked(&txt),
                        "{path}: {txt}"
                    );
                }
            }
        }
        let empty = SubsonicApp::production(MemStore::empty());
        let tok = format!("u=test&t={}&s=abc", crate::auth::md5_hex(b"test-passabc"));
        for (creds, code) in [("apiKey=test-key-1", 44), (tok.as_str(), 40)] {
            let r = get(&empty, "/rest/getArtists", &format!("{creds}&f=json"));
            let txt = String::from_utf8(r.body).unwrap();
            assert!(txt.contains(&format!("\"code\":{code}")) && !leaked(&txt));
        }
    }
}
