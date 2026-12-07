//! Acceptance tests: per-worker structured logging standard with trace IDs.
//!
//! Slice contract for the `mb` worker. The fixture is illustrative; this test
//! validates only the documented logging envelope and obvious privacy hazards.
//!
//! Static fixtures only: no live Cloudflare tail, no network, and no new deps.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const EXPECTED_WORKER: &str = "mb";
const FIXTURE_REL: &str = "tests/fixtures/logging_golden.json";
const DOC_REL: &str = "../../docs/logging-standard.md";
const REQUIRED_FIELDS: &[&str] = &["ts", "level", "worker", "trace_id", "event", "fields"];
const ALLOWED_LEVELS: &[&str] = &["debug", "info", "warn", "error"];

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

fn timestamp_is_valid_utc(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes.last() != Some(&b'Z')
    {
        return false;
    }
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        let text = std::str::from_utf8(bytes.get(range)?).ok()?;
        if text.bytes().all(|b| b.is_ascii_digit()) {
            text.parse().ok()
        } else {
            None
        }
    };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        number(0..4),
        number(5..7),
        number(8..10),
        number(11..13),
        number(14..16),
        number(17..19),
    ) else {
        return false;
    };
    if year == 0
        || !(1..=12).contains(&month)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=59).contains(&second)
    {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day == 0 || day > days {
        return false;
    }
    let mut pos = 19;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == start {
            return false;
        }
    }
    pos == bytes.len() - 1
}

fn valid_event(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value.contains('.')
        && !value.starts_with(['.', '_'])
        && !value.ends_with(['.', '_'])
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.')
}

#[test]
fn golden_line_conforms_to_exact_schema() {
    let line = read_artifact(FIXTURE_REL, "golden log-line fixture");
    let object = parse_line(&line);
    let expected: BTreeSet<_> = REQUIRED_FIELDS.iter().copied().collect();
    let actual: BTreeSet<_> = object.keys().map(String::as_str).collect();
    assert_eq!(
        actual, expected,
        "fixture must have exactly the six schema keys"
    );
    assert!(
        matches!(object.get("ts"), Some(JsonValue::String(ts)) if timestamp_is_valid_utc(ts)),
        "ts must be a valid RFC3339 UTC timestamp"
    );
    assert!(
        matches!(object.get("level"), Some(JsonValue::String(level)) if ALLOWED_LEVELS.contains(&level.as_str())),
        "level must be a recognized string"
    );
    assert!(
        matches!(object.get("worker"), Some(JsonValue::String(worker)) if worker == EXPECTED_WORKER),
        "worker must match this package"
    );
    assert!(
        matches!(object.get("trace_id"), Some(JsonValue::String(id)) if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
        "trace_id must be 32 lowercase hex chars"
    );
    assert!(
        matches!(object.get("event"), Some(JsonValue::String(event)) if valid_event(event) && event.starts_with(&format!("{}.", EXPECTED_WORKER))),
        "event must be a lowercase mb.* name"
    );
    let Some(JsonValue::Object(fields)) = object.get("fields") else {
        panic!("fields must be a JSON object");
    };
    assert!(
        fields.values().all(|value| matches!(
            value,
            JsonValue::String(_) | JsonValue::Number | JsonValue::Bool | JsonValue::Null
        )),
        "fields values must be flat JSON primitives"
    );
}

#[test]
fn timestamp_validation_rejects_impossible_dates_and_times() {
    for timestamp in [
        "2099-13-45T99:99:99Z",
        "2099-02-29T12:00:00Z",
        "2099-01-01T24:00:00Z",
        "2099-01-01T12:60:00Z",
        "2099-01-01T12:00:60Z",
    ] {
        assert!(
            !timestamp_is_valid_utc(timestamp),
            "accepted impossible timestamp {timestamp}"
        );
    }
    assert!(timestamp_is_valid_utc("2000-02-29T23:59:59.123Z"));
    assert!(!timestamp_is_valid_utc("1900-02-29T00:00:00Z"));
}

#[test]
fn parser_rejects_duplicate_keys_and_trailing_data() {
    let duplicate = JsonParser::parse(r#"{"a":1,"a":2}"#).unwrap_err();
    assert!(
        duplicate.contains("duplicate object key"),
        "unexpected duplicate-key error: {duplicate}"
    );
    let trailing = JsonParser::parse(r#"{"a":1} trailing"#).unwrap_err();
    assert!(
        trailing.contains("trailing data"),
        "unexpected trailing-data error: {trailing}"
    );
}

#[test]
fn logging_standard_doc_pins_schema() {
    let doc = read_artifact(DOC_REL, "logging-standard doc");
    for field in REQUIRED_FIELDS {
        assert!(
            doc.contains(field),
            "logging-standard.md must pin `{field}`"
        );
    }
    let lower = doc.to_lowercase();
    assert!(
        lower.contains("x-trace-id") || (lower.contains("trace") && lower.contains("propagat")),
        "doc must state trace-id propagation"
    );
    assert!(
        lower.contains("redact") || lower.contains("pii") || lower.contains("secret"),
        "doc must state its redaction rule"
    );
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
