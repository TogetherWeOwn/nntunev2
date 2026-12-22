pub const WORKER_NAME: &str = "stream";

pub const REDACTED: &str = "[REDACTED]";

pub mod event {
    pub const PLAY_START: &str = "play_start";
    pub const CACHE_HIT: &str = "cache_hit";
    pub const CACHE_MISS: &str = "cache_miss";
    pub const BYTES_SERVED: &str = "bytes_served";
    pub const PREFETCH_ENQUEUED: &str = "prefetch_enqueued";
    pub const PROVIDER_ERROR: &str = "provider_error";
}

#[must_use]
pub fn is_valid_trace_id(raw: &str) -> bool {
    raw.len() == 32
        && raw
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[must_use]
pub fn normalize_trace_id(raw: Option<&str>) -> Option<String> {
    match raw {
        Some(value) if is_valid_trace_id(value) => Some(value.to_string()),
        _ => None,
    }
}

pub const BUILD_SHA_UNKNOWN: &str = "unknown";

#[must_use]
pub fn is_build_sha_known(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[must_use]
pub fn normalize_build_sha(raw: Option<&str>) -> String {
    match raw {
        Some(value) if is_build_sha_known(value) => value.to_string(),
        _ => BUILD_SHA_UNKNOWN.to_string(),
    }
}

#[must_use]
pub fn is_valid_event(event: &str) -> bool {
    !event.is_empty()
        && event.len() <= 96
        && !event.starts_with(['.', '_'])
        && !event.ends_with(['.', '_'])
        && event
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.')
}

#[must_use]
pub fn is_valid_level(level: &str) -> bool {
    matches!(level, "debug" | "info" | "warn" | "error")
}

#[must_use]
pub fn is_valid_ts(ts: &str) -> bool {
    let bytes = ts.as_bytes();
    bytes.len() >= 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes.last() == Some(&b'Z')
}

const BANNED_KEY_PARTS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "api_key",
    "apikey",
    "token",
    "cookie",
    "authorization",
    "private_key",
    "mnemonic",
    "ssn",
    "credit_card",
    "card_number",
    "cvv",
    "email",
    "session",
    "address",
    "phone",
    "payment",
    "postal",
];

const BANNED_NAME_PARTS: &[&str] = &[
    "username",
    "firstname",
    "lastname",
    "fullname",
    "displayname",
    "givenname",
    "familyname",
    "nickname",
    "surname",
];

#[must_use]
pub fn is_banned_field_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let has_ip_component = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == "ip")
        || ["clientip", "remoteip", "ipaddress"]
            .iter()
            .any(|part| lower.contains(part));
    let has_name_component = lower == "name"
        || lower.starts_with("name_")
        || lower.contains("_name")
        || BANNED_NAME_PARTS.iter().any(|part| lower.contains(part));
    has_ip_component
        || has_name_component
        || BANNED_KEY_PARTS.iter().any(|part| lower.contains(part))
}

const SECRET_VALUE_PREFIXES: &[&str] = &[
    "sk-", "sk_live_", "sk_test_", "tok_", "ghp_", "gho_", "ghu_", "xoxb-", "xoxp-",
];

const SECRET_VALUE_MARKERS: &str =
    "password= password: secret= secret: apikey= api_key= authorization: authorization=";

#[must_use]
pub fn looks_like_secret_value(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.split_whitespace().any(|word| {
        matches!(word, "bearer" | "token")
            || SECRET_VALUE_PREFIXES
                .iter()
                .any(|marker| word.starts_with(marker))
    }) || SECRET_VALUE_MARKERS
        .split_whitespace()
        .any(|marker| lower.contains(marker))
}

#[must_use]
pub fn looks_like_ipv4_value(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 4 && parts.iter().all(|part| part.parse::<u8>().is_ok())
}

#[must_use]
pub fn looks_like_email_value(value: &str) -> bool {
    let mut parts = value.split('@');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(local), Some(domain), None) => {
            !local.is_empty() && !domain.is_empty() && domain.contains('.')
        }
        _ => false,
    }
}

#[must_use]
pub fn looks_like_ipv6_value(value: &str) -> bool {
    value.parse::<std::net::Ipv6Addr>().is_ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldRejection {
    BannedKey(String),
    SecretValue,
    PiiValue,
    IpValue,
    Limit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldValue {
    Str(String),
    UInt(u64),
    Int(i64),
    Bool(bool),
    Null,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogFields {
    fields: Vec<(String, FieldValue)>,
}

impl LogFields {
    #[must_use]
    pub fn new() -> Self {
        Self { fields: Vec::new() }
    }

    pub fn insert_str(&mut self, key: &str, value: &str) -> Result<(), FieldRejection> {
        check_key(key, self.fields.len())?;
        check_str_value(value)?;
        self.fields
            .push((key.to_string(), FieldValue::Str(value.to_string())));
        Ok(())
    }

    pub fn insert_uint(&mut self, key: &str, value: u64) -> Result<(), FieldRejection> {
        check_key(key, self.fields.len())?;
        self.fields.push((key.to_string(), FieldValue::UInt(value)));
        Ok(())
    }

    pub fn insert_int(&mut self, key: &str, value: i64) -> Result<(), FieldRejection> {
        check_key(key, self.fields.len())?;
        self.fields.push((key.to_string(), FieldValue::Int(value)));
        Ok(())
    }

    pub fn insert_bool(&mut self, key: &str, value: bool) -> Result<(), FieldRejection> {
        check_key(key, self.fields.len())?;
        self.fields.push((key.to_string(), FieldValue::Bool(value)));
        Ok(())
    }

    pub fn insert_null(&mut self, key: &str) -> Result<(), FieldRejection> {
        check_key(key, self.fields.len())?;
        self.fields.push((key.to_string(), FieldValue::Null));
        Ok(())
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    fn render_into(&self, out: &mut String) {
        out.push('{');
        for (i, (key, value)) in self.fields.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_quoted(key, out);
            out.push(':');
            match value {
                FieldValue::Str(text) => push_quoted(text, out),
                FieldValue::UInt(n) => out.push_str(&n.to_string()),
                FieldValue::Int(n) => out.push_str(&n.to_string()),
                FieldValue::Bool(true) => out.push_str("true"),
                FieldValue::Bool(false) => out.push_str("false"),
                FieldValue::Null => out.push_str("null"),
            }
        }
        out.push('}');
    }
}

fn check_key(key: &str, field_count: usize) -> Result<(), FieldRejection> {
    if field_count >= 32 {
        return Err(FieldRejection::Limit);
    }
    if key.is_empty() || key.len() > 96 || is_banned_field_key(key) {
        return Err(FieldRejection::BannedKey(REDACTED.to_owned()));
    }
    check_str_value(key)
}

pub(crate) fn check_str_value(value: &str) -> Result<(), FieldRejection> {
    if value.len() > 1024 {
        return Err(FieldRejection::Limit);
    }
    if looks_like_secret_value(value) {
        return Err(FieldRejection::SecretValue);
    }
    if looks_like_email_value(value) {
        return Err(FieldRejection::PiiValue);
    }
    if value
        .split(|c: char| c.is_whitespace() || "/,;()=\"".contains(c))
        .any(|part| {
            looks_like_ipv4_value(part.trim_matches(['[', ']']))
                || looks_like_ipv6_value(part.trim_matches(['[', ']']))
                || part.parse::<std::net::SocketAddr>().is_ok()
        })
    {
        return Err(FieldRejection::IpValue);
    }
    Ok(())
}

fn push_quoted(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[must_use]
pub fn render_log_line(
    ts: &str,
    level: &str,
    trace_id: &str,
    evt: &str,
    fields: &LogFields,
) -> Option<String> {
    if !is_valid_ts(ts)
        || !is_valid_level(level)
        || !is_valid_trace_id(trace_id)
        || !is_valid_event(evt)
    {
        return None;
    }
    let mut out = String::with_capacity(192);
    out.push_str("{\"ts\":");
    push_quoted(ts, &mut out);
    out.push_str(",\"level\":");
    push_quoted(level, &mut out);
    out.push_str(",\"worker\":");
    push_quoted(WORKER_NAME, &mut out);
    out.push_str(",\"trace_id\":");
    push_quoted(trace_id, &mut out);
    out.push_str(",\"event\":");
    push_quoted(evt, &mut out);
    out.push_str(",\"fields\":");
    fields.render_into(&mut out);
    out.push('}');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";
    const TS: &str = "2026-10-15T20:00:00.123Z";

    #[test]
    fn trace_validation_matches_the_standard() {
        assert!(is_valid_trace_id(TRACE));
        assert!(is_valid_trace_id("00000000000000000000000000000000"));
        for bad in [
            "",
            "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6",
            "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c0",
            "9F3A4C2E1B5D4F6A8C7E9D0B1A2F4E6C",
            "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6g",
            "9f3a4c2e-1b5d-4f6a-8c7e-9d0b1a2f4e6c",
            " Bearer abc123",
        ] {
            assert!(!is_valid_trace_id(bad), "accepted {bad}");
        }
    }

    #[test]
    fn fields_reject_banned_keys() {
        for key in [
            "contact_email",
            "client_ip",
            "ip_address",
            "session_id",
            "name",
            "display_name",
            "password",
            "grant_token",
            "api_key",
            "home_address",
            "phone_number",
            "payment_method",
            "postal_code",
            "",
        ] {
            let mut fields = LogFields::new();
            assert!(
                fields.insert_str(key, "safe").is_err(),
                "accepted banned key {key}"
            );
        }
        for key in [
            "ship_id",
            "zip_code",
            "filename",
            "namespace",
            "trip",
            "track_id",
        ] {
            let mut fields = LogFields::new();
            assert!(
                fields.insert_str(key, "safe").is_ok(),
                "rejected safe key {key}"
            );
        }
    }

    #[test]
    fn fields_reject_secret_pii_and_ip_values() {
        for value in [
            "Bearer abc123",
            "Token abc123",
            "sk-live-example",
            "sk_live_example",
            "tok_example",
            "password=hunter2",
        ] {
            let mut fields = LogFields::new();
            assert!(
                fields.insert_str("detail", value).is_err(),
                "accepted secret value {value}"
            );
        }
        let mut ok = LogFields::new();
        assert!(ok.insert_str("stage", "task-queued").is_ok());
        assert!(ok.insert_str("marker", REDACTED).is_ok());

        for value in ["a@example.com", "user+tag@mail.example.co"] {
            let mut fields = LogFields::new();
            assert!(
                fields.insert_str("contact", value).is_err(),
                "accepted email value {value}"
            );
        }
        let mut fields = LogFields::new();
        assert!(fields.insert_str("contact", "not-an-email").is_ok());

        let mut fields = LogFields::new();
        assert!(fields.insert_str("host", "192.0.2.1").is_err());
        let mut fields = LogFields::new();
        assert!(fields.insert_str("host", "256.0.2.1").is_ok());
        for value in ["::1", "2001:db8::1"] {
            let mut fields = LogFields::new();
            assert!(
                fields.insert_str("host", value).is_err(),
                "accepted IPv6 value {value}"
            );
        }
        for value in ["nzb:sha256:abc123", "12:00:00", "ingest:u1:abc:upload"] {
            let mut fields = LogFields::new();
            assert!(
                fields.insert_str("detail", value).is_ok(),
                "rejected operational value {value}"
            );
        }
    }

    #[test]
    fn rejection_never_echoes_values() {
        let mut fields = LogFields::new();
        let err = fields.insert_str("detail", "password=hunter2").unwrap_err();
        assert_eq!(err, FieldRejection::SecretValue);
        assert!(!format!("{err:?}").contains("hunter2"));
    }

    #[test]
    fn strings_escape_without_breaking_json_shape() {
        let mut fields = LogFields::new();
        fields.insert_str("note", "a\"b\\c").unwrap();
        fields.insert_uint("bytes", 7).unwrap();
        fields.insert_int("delta", -3).unwrap();
        fields.insert_bool("ok", true).unwrap();
        fields.insert_null("opt").unwrap();
        let line =
            render_log_line(TS, "info", TRACE, event::BYTES_SERVED, &fields).expect("must render");
        assert!(line.contains("\"note\":\"a\\\"b\\\\c\""));
        assert!(line.contains("\"bytes\":7"));
        assert!(line.contains("\"delta\":-3"));
        assert!(line.contains("\"ok\":true"));
        assert!(line.contains("\"opt\":null"));
    }
}
