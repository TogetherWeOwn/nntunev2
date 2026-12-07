//! Acceptance tests: per-worker structured logging standard with trace IDs.
//!
//! Slice contract for the `ingest` worker. The fixture is illustrative; this test
//! validates only the documented logging envelope and obvious privacy hazards.
//!
//! Static fixtures only: no live Cloudflare tail, no network, and no new deps.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const REQUIRED_FIELDS: &[&str] = &["ts", "level", "worker", "trace_id", "event", "fields"];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_artifact(rel: &str, what: &str) -> String {
    let path = manifest_dir().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|_| {
        panic!(
            "RED (expected before the build): missing {what} at {rel} (resolved to {})",
            path.display()
        )
    })
}

#[derive(Debug, PartialEq)]
enum JsonValue {
    Object(BTreeMap<String, JsonValue>),
    Array,
    String(String),
    Number,
    Bool,
    Null,
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(input: &'a str) -> Result<JsonValue, String> {
        let mut parser = Self {
            bytes: input.as_bytes(),
            pos: 0,
        };
        let value = parser.value()?;
        parser.ws();
        if parser.pos != parser.bytes.len() {
            return Err("trailing data".into());
        }
        Ok(value)
    }

    fn ws(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.pos += 1;
        }
    }

    fn byte(&mut self, expected: u8) -> Result<(), String> {
        self.ws();
        if self.bytes.get(self.pos) == Some(&expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!(
                "expected '{}' at byte {}",
                expected as char, self.pos
            ))
        }
    }

    fn value(&mut self) -> Result<JsonValue, String> {
        self.ws();
        match self.bytes.get(self.pos).copied() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(JsonValue::String),
            Some(b't') => {
                self.literal(b"true")?;
                Ok(JsonValue::Bool)
            }
            Some(b'f') => {
                self.literal(b"false")?;
                Ok(JsonValue::Bool)
            }
            Some(b'n') => {
                self.literal(b"null")?;
                Ok(JsonValue::Null)
            }
            Some(b'-' | b'0'..=b'9') => {
                self.number()?;
                Ok(JsonValue::Number)
            }
            _ => Err(format!("invalid value at byte {}", self.pos)),
        }
    }

    fn literal(&mut self, expected: &[u8]) -> Result<(), String> {
        if self.bytes.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Ok(())
        } else {
            Err(format!("invalid literal at byte {}", self.pos))
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.byte(b'"')?;
        let mut out = String::new();
        loop {
            let byte = *self.bytes.get(self.pos).ok_or("unterminated string")?;
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos).ok_or("unterminated escape")?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.hex_quad()?;
                            let scalar = if (0xD800..=0xDBFF).contains(&code) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err("missing low surrogate".into());
                                }
                                self.pos += 2;
                                let low = self.hex_quad()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("invalid low surrogate".into());
                                }
                                0x10000
                                    + ((u32::from(code) - 0xD800) << 10)
                                    + (u32::from(low) - 0xDC00)
                            } else {
                                u32::from(code)
                            };
                            out.push(char::from_u32(scalar).ok_or("invalid unicode scalar")?);
                        }
                        _ => return Err("invalid string escape".into()),
                    }
                }
                0..=0x1f => return Err("control byte in string".into()),
                0x20..=0x7f => out.push(char::from(byte)),
                _ => {
                    self.pos -= 1;
                    let tail = std::str::from_utf8(&self.bytes[self.pos..])
                        .map_err(|_| "invalid utf-8")?;
                    let ch = tail.chars().next().ok_or("invalid utf-8")?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    fn hex_quad(&mut self) -> Result<u16, String> {
        let digits = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or("short unicode escape")?;
        let text = std::str::from_utf8(digits).map_err(|_| "invalid unicode escape")?;
        let value = u16::from_str_radix(text, 16).map_err(|_| "invalid unicode escape")?;
        self.pos += 4;
        Ok(value)
    }

    fn number(&mut self) -> Result<(), String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
            }
            _ => return Err("invalid number".into()),
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            let fraction = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if fraction == self.pos {
                return Err("empty number fraction".into());
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exponent = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if exponent == self.pos {
                return Err("empty number exponent".into());
            }
        }
        if start == self.pos {
            Err("invalid number".into())
        } else {
            Ok(())
        }
    }

    fn object(&mut self) -> Result<JsonValue, String> {
        self.byte(b'{')?;
        let mut object = BTreeMap::new();
        self.ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(object));
        }
        loop {
            self.ws();
            let key = self.string()?;
            self.byte(b':')?;
            let value = self.value()?;
            if object.insert(key, value).is_some() {
                return Err("duplicate object key".into());
            }
            self.ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
        Ok(JsonValue::Object(object))
    }

    fn array(&mut self) -> Result<JsonValue, String> {
        self.byte(b'[')?;
        self.ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonValue::Array);
        }
        loop {
            self.value()?;
            self.ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
        Ok(JsonValue::Array)
    }
}

fn parse_line(line: &str) -> BTreeMap<String, JsonValue> {
    let JsonValue::Object(object) = JsonParser::parse(line).expect("fixture must be valid JSON")
    else {
        panic!("golden fixture must be one JSON object");
    };
    object
}

/// The local matcher must agree with the shared emitter (`nntune-logging`)
/// on every prohibited and acceptable key, so the two cannot drift apart.
#[test]
fn banned_key_lists_agree_with_shared_validator() {
    for key in [
        "contact_email",
        "client_ip",
        "ip_address",
        "ipv4",
        "ipv6",
        "ipv4_address",
        "ipv6_address",
        "client_ipv4",
        "session_id",
        "name",
        "display_name",
        "nickname",
        "surname",
        "password",
        "grant_token",
        "user_credentials",
        "passphrase",
        "privatekey",
        "payment_details",
        "payment_method",
        "postal_code",
        "zip_code",
        "home_address",
        "street_name",
        "request_body",
        "response_body",
        "complete_headers",
        "raw_query",
        "query_string",
        "nzb_contents",
        "nzb_xml",
    ] {
        assert!(
            nntune_logging::is_banned_field_key(key),
            "shared validator accepts prohibited key {key}"
        );
    }
    for key in [
        "ship_id",
        "filename",
        "namespace",
        "trip",
        "nzb_id",
        "query_ms",
        "body_bytes",
        "header_count",
        "payment_id",
        "gzip_ratio",
    ] {
        assert!(
            !nntune_logging::is_banned_field_key(key),
            "shared validator rejects acceptable key {key}"
        );
    }
}

// ---------------------------------------------------------------------------
// Structured-emission migration: every formerly raw console line in the
// fetch paths (`src/lib.rs`) and the queue consumer
// (`src/queue_consumer.rs`) must go through the existing structured
// emitter with one of the stable event names below, the build SHA, and
// the trace already in scope at the site (the fetch trace, or the queue
// message's trace in the consumer). Failure detail (Debug payloads,
// free-form error text, URLs, credentials, NZB content, provider hosts,
// user input) must never reach an emitted field or a returned error
// string: failures log names and categories only.
//
// `src/repair.rs` is owned by a separate slice and is excluded from the
// scans below; every other production file in this crate is covered.
// The production paths are wasm-only, so wiring is pinned by source scan
// (the established pattern in this crate) and the envelope itself is
// exercised behaviorally through the shared emitter the production
// `emit()` renders with.
// ---------------------------------------------------------------------------

const MIGRATION_TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";
const MIGRATION_BUILD_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const LIB_RS: &str = "src/lib.rs";
const QUEUE_CONSUMER_RS: &str = "src/queue_consumer.rs";

/// One stable event per migrated raw call site: (event, file that emits it).
const MIGRATED_EVENTS: &[(&str, &str)] = &[
    // Fetch paths.
    ("ingest.queue.enqueue_failed", LIB_RS),
    ("ingest.queue.binding_missing", LIB_RS),
    ("ingest.meter.binding_missing", LIB_RS),
    ("ingest.meter.write_failed", LIB_RS),
    ("ingest.library_db.binding_missing", LIB_RS),
    ("ingest.library_db.connection_failed", LIB_RS),
    ("ingest.admission.commit_failed", LIB_RS),
    ("ingest.admission_checkpoint.read_failed", LIB_RS),
    ("ingest.admission_checkpoint.write_failed", LIB_RS),
    ("ingest.admission_checkpoint.redrive_enqueue_failed", LIB_RS),
    ("ingest.replay_checkpoint.read_failed", LIB_RS),
    ("ingest.payload.write_failed", LIB_RS),
    ("ingest.payload.put_failed", LIB_RS),
    ("ingest.payload.binding_missing", LIB_RS),
    // Queue consumer. `ingest.payload.binding_missing` is shared with the
    // fetch payload store: same binding, same failure, same event.
    ("ingest.payload.read_failed", QUEUE_CONSUMER_RS),
    ("ingest.payload.binding_missing", QUEUE_CONSUMER_RS),
    ("ingest.verify.size_refused_terminal", QUEUE_CONSUMER_RS),
    ("ingest.verify_progress.read_failed", QUEUE_CONSUMER_RS),
    ("ingest.scratch.binding_missing", QUEUE_CONSUMER_RS),
    ("ingest.verify_progress.write_failed", QUEUE_CONSUMER_RS),
    ("ingest.match_payload.read_failed", QUEUE_CONSUMER_RS),
    ("ingest.library.upsert_failed", QUEUE_CONSUMER_RS),
    ("ingest.checkpoint.write_failed", QUEUE_CONSUMER_RS),
    ("ingest.checkpoint.read_failed", QUEUE_CONSUMER_RS),
    ("ingest.continuation.enqueue_failed", QUEUE_CONSUMER_RS),
    ("ingest.continuation.binding_missing", QUEUE_CONSUMER_RS),
    ("ingest.dlq.send_failed", QUEUE_CONSUMER_RS),
    ("ingest.dlq.binding_missing", QUEUE_CONSUMER_RS),
];

fn production_source(rel: &str) -> String {
    let source = read_artifact(rel, "production source");
    match source.split_once("\n#[cfg(test)]") {
        Some((production, _)) => production.to_string(),
        None => source,
    }
}

fn assert_event_emitted_from(event: &str, rel: &str, production: &str) {
    assert!(
        production.contains(&format!("\"{event}\"")),
        "RED (expected before the build): {rel} must emit the stable event \
         {event} through the structured emitter instead of a raw console line"
    );
}

fn render_migrated_line(event: &str, fields: serde_json::Value) -> String {
    let field_map = nntune_logging::fields_from_json(fields)
        .unwrap_or_else(|e| panic!("synthetic fields for {event} must validate: {e}"));
    let record = nntune_logging::LogRecord::new(
        nntune_logging::Worker::Ingest,
        nntune_logging::Level::Error,
        MIGRATION_TRACE,
        event,
        field_map,
        1_792_094_400_123,
    )
    .unwrap_or_else(|e| panic!("migrated event {event} must render: {e}"));
    record.to_json_line()
}

#[test]
fn hostile_sentinels_never_reach_a_migrated_event_line() {
    let lib = production_source(LIB_RS);
    let consumer = production_source(QUEUE_CONSUMER_RS);
    // Synthetic hostile inputs only: credential-shaped values, a URL with
    // an embedded credential marker, personal data, and IP addresses must
    // be refused at field validation (the production emitter drops the
    // whole line), and a newline must never forge a second log line.
    let hostile_values = [
        "Bearer SENTINEL9f3a",
        "tok_SENTINEL9f3a",
        "provider replied password=SENTINEL9f3a",
        "https://sentinel.invalid/fetch?api_key=SENTINEL9f3a",
        "someone@sentinel.invalid",
        "192.0.2.99",
        "2001:db8::99",
    ];
    let mut checked: BTreeSet<&str> = BTreeSet::new();
    for (event, rel) in MIGRATED_EVENTS {
        if !checked.insert(event) {
            continue;
        }
        let production = if *rel == LIB_RS { &lib } else { &consumer };
        assert_event_emitted_from(event, rel, production);
        for hostile in hostile_values {
            let fields = serde_json::json!({
                "job_id": hostile,
                "build_sha": MIGRATION_BUILD_SHA,
            });
            assert!(
                nntune_logging::fields_from_json(fields).is_err(),
                "{event} must refuse a hostile field value instead of logging it: {hostile}"
            );
        }
        for banned_key in ["nzb_contents", "authorization", "provider_api_key"] {
            let fields = serde_json::json!({
                banned_key: "SENTINEL9f3a",
                "build_sha": MIGRATION_BUILD_SHA,
            });
            assert!(
                nntune_logging::fields_from_json(fields).is_err(),
                "{event} must refuse the banned field key {banned_key}"
            );
        }
        // A newline-bearing value may only ever appear escaped inside the
        // one JSON object; it must not split or forge log lines.
        let line = render_migrated_line(
            event,
            serde_json::json!({
                "stage": "ok\n{\"forged\":true}",
                "build_sha": MIGRATION_BUILD_SHA,
            }),
        );
        assert!(
            !line.contains('\n'),
            "{event} rendered a raw newline from field input"
        );
        let object = parse_line(&line);
        assert_eq!(
            object.len(),
            REQUIRED_FIELDS.len(),
            "{event} newline input must stay inside the single six-key object"
        );
    }
}
