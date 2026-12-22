use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use nntune_ssrf_guard::ip_is_forbidden;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const RESOLUTION_TIMEOUT_MS: u64 = 5_000;
pub const DIAL_TIMEOUT_MS: u64 = 5_000;
pub const TOTAL_TIMEOUT_MS: u64 = 15_000;
pub const MAX_TEST_CONCURRENCY: u32 = 2;
pub const MAX_DIAL_ADDRESSES: usize = 4;
pub const TEST_CONNECTION_WINDOW_SECS: u64 = 60;
pub const TEST_CONNECTION_MAX_ATTEMPTS: u32 = 5;
pub const MAX_CONNECTIONS_CEILING: u32 = 50;
pub const INDEXER_ALLOW_REDIRECTS: bool = false;

pub const ALLOWED_NNTP_PORTS: &[u16] = &[119, 563];

pub fn nntp_port_allowed(port: u16) -> bool {
    ALLOWED_NNTP_PORTS.contains(&port)
}

pub const PROVIDER_AUTH_EXPIRED_CODE: &str = "provider_auth_expired";

pub const PROVIDER_ROTATE_AUDIT_ACTION: &str = "vault.rotate";

pub fn provider_rotation_audit_action() -> &'static str {
    PROVIDER_ROTATE_AUDIT_ACTION
}

pub fn provider_auth_expired_body() -> String {
    serde_json::json!({ "error": PROVIDER_AUTH_EXPIRED_CODE }).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    Invalid,
    CorruptStoredData,
    Crypto,
    RandomnessUnavailable,
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "vault unavailable")
    }
}

impl From<crate::random::CryptoError> for VaultError {
    fn from(_: crate::random::CryptoError) -> Self {
        VaultError::RandomnessUnavailable
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub host: String,
    pub port: u16,
    pub tls: bool,
    pub username: String,
    pub password: String,
    pub max_connections: u32,
    #[serde(default)]
    pub allow_insecure_plaintext: bool,
}

pub const INSECURE_PLAINTEXT_AUDIT_ACTION: &str = "vault.update.insecure_plaintext";

#[derive(Clone, Serialize, Deserialize)]
pub struct IndexerConfig {
    pub url: String,
    pub api_key: String,
}

impl std::fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls)
            .field("max_connections", &self.max_connections)
            .field("password", &"<redacted>")
            .finish()
    }
}

impl std::fmt::Debug for IndexerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexerConfig")
            .field("url", &self.url)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

pub trait DnsResolver {
    fn resolve(&self, host: &str) -> Vec<IpAddr>;
}

fn host_shape_ok(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.contains("://")
        || host.contains('/')
        || host.contains('@')
        || host.contains(':')
        || host.contains(' ')
    {
        return false;
    }
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    if !host.split('.').all(valid_dns_label) {
        return false;
    }

    matches!(url::Host::parse(host), Ok(url::Host::Domain(_)))
}

/// Vetted destination for one immediate outbound connection. Do not store
/// this across requests: validate again at dial/fetch time, dial `host`
/// (the runtime resolves it for routing and uses it for TLS SNI/certificate
/// checks and the HTTP Host header — never dial a bare IP literal for TLS,
/// which would verify the certificate against the address). The dialed
/// `addresses` are the vetted set the hostname resolved to at validation
/// time; workerd reports the dial string itself as
/// `SocketInfo.remote_address`, so a socket probe cannot check the
/// connected peer against this set — containment is the fresh validation
/// plus the allowlisted port and timeouts. Never let the transport
/// re-resolve the hostname itself.
#[derive(Debug)]
pub struct ValidatedTarget {
    host: String,
    port: u16,
    addresses: Vec<IpAddr>,
}

impl ValidatedTarget {
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn addresses(&self) -> &[IpAddr] {
        &self.addresses
    }
}

fn resolve_public_target(
    host: &str,
    port: u16,
    dns: &impl DnsResolver,
) -> Result<ValidatedTarget, VaultError> {
    let mut addresses = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => dns.resolve(host),
    };
    if addresses.is_empty() || addresses.iter().any(ip_is_forbidden) {
        return Err(VaultError::Invalid);
    }
    addresses.truncate(MAX_DIAL_ADDRESSES);
    Ok(ValidatedTarget {
        host: host.to_string(),
        port,
        addresses,
    })
}

pub fn authorize_pool_dial(
    host: &str,
    port: u16,
    dns: &impl DnsResolver,
) -> Result<ValidatedTarget, VaultError> {
    if !host_shape_ok(host) {
        return Err(VaultError::Invalid);
    }
    if !nntp_port_allowed(port) {
        return Err(VaultError::Invalid);
    }
    resolve_public_target(host, port, dns)
}

impl ProviderConfig {
    pub fn validate(&self, dns: &impl DnsResolver) -> Result<ValidatedTarget, VaultError> {
        if !host_shape_ok(&self.host) {
            return Err(VaultError::Invalid);
        }
        if !nntp_port_allowed(self.port) {
            return Err(VaultError::Invalid);
        }
        if self.username.is_empty() || self.username.len() > 255 {
            return Err(VaultError::Invalid);
        }
        if self.password.is_empty() || self.password.len() > 1024 {
            return Err(VaultError::Invalid);
        }
        if self.max_connections == 0 || self.max_connections > MAX_CONNECTIONS_CEILING {
            return Err(VaultError::Invalid);
        }
        if !self.tls && !self.allow_insecure_plaintext {
            return Err(VaultError::Invalid);
        }
        resolve_public_target(&self.host, self.port, dns)
    }

    pub fn insecure_plaintext_acknowledged(&self) -> bool {
        !self.tls && self.allow_insecure_plaintext
    }

    pub fn audit_action(&self) -> &'static str {
        if self.insecure_plaintext_acknowledged() {
            INSECURE_PLAINTEXT_AUDIT_ACTION
        } else {
            "vault.update"
        }
    }
}

impl IndexerConfig {
    pub fn validate(&self, dns: &impl DnsResolver) -> Result<ValidatedTarget, VaultError> {
        let parsed = url::Url::parse(&self.url).map_err(|_| VaultError::Invalid)?;
        if parsed.scheme() != "https" {
            return Err(VaultError::Invalid);
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(VaultError::Invalid);
        }
        // The url crate strips ASCII tab/newline and treats backslashes as
        // slashes for https, so obfuscated shapes (`https:` + newline +
        // `//@host`, `https:\\@host`, single-slash `https:/@host`) parse
        // with empty userinfo while carrying a raw `@`. The fetch-time
        // guards reject whitespace and require a literal `https://`
        // prefix, so mirror them: refuse raw whitespace/backslash and
        // fail closed when `://` is absent, otherwise the config saves
        // here and is rejected on every fetch.
        if self.url.chars().any(|c| c.is_whitespace() || c == '\\') {
            return Err(VaultError::Invalid);
        }
        let Some(scheme_end) = self.url.find("://") else {
            return Err(VaultError::Invalid);
        };
        if &self.url[..scheme_end] != "https" {
            return Err(VaultError::Invalid);
        };
        let after = &self.url[scheme_end + 3..];
        let authority = after.split(['/', '?', '#']).next().unwrap_or_default();
        // The url crate skips any number of slashes after the scheme for
        // https, so extra-slash shapes (`https:///@host`, `https:///host`)
        // parse with a real host while the raw authority above is empty and
        // its `@` is never seen. Both fetch-time guards reject an empty
        // computed authority (`split_authority`, `check_base_url`), so
        // mirror them: an empty authority saves here and is rejected on
        // every fetch.
        if authority.is_empty() {
            return Err(VaultError::Invalid);
        }
        if authority.contains('@') {
            return Err(VaultError::Invalid);
        }
        if let Some(port) = parsed.port() {
            if port != 443 {
                return Err(VaultError::Invalid);
            }
        }
        if parsed.fragment().is_some() {
            return Err(VaultError::Invalid);
        }
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or(VaultError::Invalid)?;
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if !host_shape_ok(bare) {
            return Err(VaultError::Invalid);
        }
        if self.api_key.is_empty() || self.api_key.len() > 1024 {
            return Err(VaultError::Invalid);
        }
        let port = parsed.port_or_known_default().unwrap_or(443);
        resolve_public_target(bare, port, dns)
    }
}

fn valid_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub fn test_attempt_retention_cutoff(now_secs: u64) -> u64 {
    now_secs.saturating_sub(TEST_CONNECTION_WINDOW_SECS)
}

pub fn test_attempt_allowed(recent_attempt_secs: &[u64], now_secs: u64) -> bool {
    let in_window = recent_attempt_secs
        .iter()
        .filter(|ts| now_secs.saturating_sub(**ts) < TEST_CONNECTION_WINDOW_SECS)
        .count();
    in_window < TEST_CONNECTION_MAX_ATTEMPTS as usize
}

pub fn concurrent_test_allowed(in_flight: u32) -> bool {
    in_flight < MAX_TEST_CONCURRENCY
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestConnectionBudget {
    pub start_ms: u64,
    pub dial_deadline_ms: u64,
    pub total_deadline_ms: u64,
}

impl TestConnectionBudget {
    pub fn new(start_ms: u64) -> Self {
        Self {
            start_ms,
            dial_deadline_ms: start_ms.saturating_add(DIAL_TIMEOUT_MS),
            total_deadline_ms: start_ms.saturating_add(TOTAL_TIMEOUT_MS),
        }
    }

    pub fn dial_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.dial_deadline_ms
    }

    pub fn total_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.total_deadline_ms
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultBlob {
    pub kek_version: u32,
    pub dek_wrapped_nonce_b64url: String,
    pub dek_wrapped_b64url: String,
    pub payload_nonce_b64url: String,
    pub payload_b64url: String,
}

#[derive(Zeroize, ZeroizeOnDrop)]
struct Dek([u8; 32]);

fn random_nonce() -> Result<[u8; 12], VaultError> {
    Ok(crate::random::secure_random_bytes::<12>()?)
}

fn dek_aad(user_id: &str, kek_version: u32) -> String {
    format!("v1|dek|{}|{}", user_id, kek_version)
}

fn payload_aad(user_id: &str) -> String {
    format!("v1|vault|{}", user_id)
}

pub fn encrypt_vault(
    kek: &[u8; 32],
    kek_version: u32,
    user_id: &str,
    plaintext: &[u8],
) -> Result<VaultBlob, VaultError> {
    let mut dek_bytes = crate::random::secure_random_bytes::<32>()?;
    let dek = Dek(dek_bytes);
    dek_bytes.zeroize();

    let kek_cipher = Aes256Gcm::new_from_slice(kek).map_err(|_| VaultError::Crypto)?;
    let wrap_nonce = random_nonce()?;
    let wrapped = kek_cipher
        .encrypt(
            &Nonce::from(wrap_nonce),
            Payload {
                msg: &dek.0,
                aad: dek_aad(user_id, kek_version).as_bytes(),
            },
        )
        .map_err(|_| VaultError::Crypto)?;

    let dek_cipher = Aes256Gcm::new_from_slice(&dek.0).map_err(|_| VaultError::Crypto)?;
    let payload_nonce = random_nonce()?;
    let payload = dek_cipher
        .encrypt(
            &Nonce::from(payload_nonce),
            Payload {
                msg: plaintext,
                aad: payload_aad(user_id).as_bytes(),
            },
        )
        .map_err(|_| VaultError::Crypto)?;

    Ok(VaultBlob {
        kek_version,
        dek_wrapped_nonce_b64url: crate::b64::encode(&wrap_nonce),
        dek_wrapped_b64url: crate::b64::encode(&wrapped),
        payload_nonce_b64url: crate::b64::encode(&payload_nonce),
        payload_b64url: crate::b64::encode(&payload),
    })
}

pub fn decrypt_vault(
    kek: &[u8; 32],
    user_id: &str,
    blob: &VaultBlob,
) -> Result<Vec<u8>, VaultError> {
    let kek_cipher = Aes256Gcm::new_from_slice(kek).map_err(|_| VaultError::Crypto)?;
    let wrap_nonce: [u8; 12] = crate::b64::decode(&blob.dek_wrapped_nonce_b64url)
        .map_err(|_| VaultError::CorruptStoredData)?
        .try_into()
        .map_err(|_| VaultError::CorruptStoredData)?;
    let wrapped =
        crate::b64::decode(&blob.dek_wrapped_b64url).map_err(|_| VaultError::CorruptStoredData)?;
    let mut dek_bytes = kek_cipher
        .decrypt(
            &Nonce::from(wrap_nonce),
            Payload {
                msg: &wrapped,
                aad: dek_aad(user_id, blob.kek_version).as_bytes(),
            },
        )
        .map_err(|_| VaultError::Crypto)?;
    if dek_bytes.len() != 32 {
        dek_bytes.zeroize();
        return Err(VaultError::Crypto);
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&dek_bytes);
    dek_bytes.zeroize();
    let dek = Dek(arr);

    let dek_cipher = Aes256Gcm::new_from_slice(&dek.0).map_err(|_| VaultError::Crypto)?;
    let payload_nonce: [u8; 12] = crate::b64::decode(&blob.payload_nonce_b64url)
        .map_err(|_| VaultError::CorruptStoredData)?
        .try_into()
        .map_err(|_| VaultError::CorruptStoredData)?;
    let payload =
        crate::b64::decode(&blob.payload_b64url).map_err(|_| VaultError::CorruptStoredData)?;
    dek_cipher
        .decrypt(
            &Nonce::from(payload_nonce),
            Payload {
                msg: &payload,
                aad: payload_aad(user_id).as_bytes(),
            },
        )
        .map_err(|_| VaultError::Crypto)
}

pub fn rewrap_dek(
    old_kek: &[u8; 32],
    new_kek: &[u8; 32],
    new_version: u32,
    user_id: &str,
    blob: &VaultBlob,
) -> Result<VaultBlob, VaultError> {
    let old_cipher = Aes256Gcm::new_from_slice(old_kek).map_err(|_| VaultError::Crypto)?;
    let wrap_nonce: [u8; 12] = crate::b64::decode(&blob.dek_wrapped_nonce_b64url)
        .map_err(|_| VaultError::CorruptStoredData)?
        .try_into()
        .map_err(|_| VaultError::CorruptStoredData)?;
    let wrapped =
        crate::b64::decode(&blob.dek_wrapped_b64url).map_err(|_| VaultError::CorruptStoredData)?;
    let mut dek_bytes = old_cipher
        .decrypt(
            &Nonce::from(wrap_nonce),
            Payload {
                msg: &wrapped,
                aad: dek_aad(user_id, blob.kek_version).as_bytes(),
            },
        )
        .map_err(|_| VaultError::Crypto)?;
    if dek_bytes.len() != 32 {
        dek_bytes.zeroize();
        return Err(VaultError::Crypto);
    }

    let new_cipher = Aes256Gcm::new_from_slice(new_kek).map_err(|_| VaultError::Crypto)?;
    let new_nonce = random_nonce()?;
    let wrap_result = new_cipher.encrypt(
        &Nonce::from(new_nonce),
        Payload {
            msg: &dek_bytes,
            aad: dek_aad(user_id, new_version).as_bytes(),
        },
    );
    dek_bytes.zeroize();
    let new_wrapped = wrap_result.map_err(|_| VaultError::Crypto)?;

    Ok(VaultBlob {
        kek_version: new_version,
        dek_wrapped_nonce_b64url: crate::b64::encode(&new_nonce),
        dek_wrapped_b64url: crate::b64::encode(&new_wrapped),
        payload_nonce_b64url: blob.payload_nonce_b64url.clone(),
        payload_b64url: blob.payload_b64url.clone(),
    })
}

pub fn rotate_provider_credentials(
    kek: &[u8; 32],
    kek_version: u32,
    user_id: &str,
    old_blob: &VaultBlob,
    new_config: &ProviderConfig,
    dns: &impl DnsResolver,
) -> Result<VaultBlob, VaultError> {
    if new_config.password.is_empty() {
        return Err(VaultError::Invalid);
    }
    let mut plaintext = decrypt_vault(kek, user_id, old_blob)?;
    let parsed: Result<serde_json::Value, _> = serde_json::from_slice(&plaintext);
    plaintext.zeroize();
    let mut row = parsed.map_err(|_| VaultError::Invalid)?;
    let row_obj = row.as_object_mut().ok_or(VaultError::Invalid)?;
    let provider = match row_obj.get_mut("provider") {
        Some(serde_json::Value::Object(_)) => row_obj["provider"]
            .as_object_mut()
            .ok_or(VaultError::Invalid)?,
        Some(_) => return Err(VaultError::Invalid),
        None => row_obj,
    };
    let mut bound = false;
    for (field, expected) in [
        ("host", new_config.host.as_str()),
        ("username", new_config.username.as_str()),
    ] {
        match provider.get(field) {
            Some(serde_json::Value::String(stored)) => {
                bound = true;
                if stored != expected {
                    return Err(VaultError::Invalid);
                }
            }
            Some(_) => return Err(VaultError::Invalid),
            None => {}
        }
    }
    if !bound {
        return Err(VaultError::Invalid);
    }
    let retained_matches = [
        provider
            .get("port")
            .map(|v| v.as_u64() == Some(u64::from(new_config.port))),
        provider
            .get("tls")
            .map(|v| v.as_bool() == Some(new_config.tls)),
        provider
            .get("max_connections")
            .map(|v| v.as_u64() == Some(u64::from(new_config.max_connections))),
    ];
    if retained_matches.contains(&Some(false)) {
        return Err(VaultError::Invalid);
    }
    match provider.get("allow_insecure_plaintext") {
        Some(v) if v.as_bool() == Some(new_config.allow_insecure_plaintext) => {}
        None if !new_config.allow_insecure_plaintext => {}
        _ => return Err(VaultError::Invalid),
    }
    new_config.validate(dns)?;
    provider.insert(
        "password".to_string(),
        serde_json::Value::String(new_config.password.clone()),
    );
    let bytes = serde_json::to_vec(&row).map_err(|_| VaultError::Invalid)?;
    encrypt_vault(kek, kek_version, user_id, &bytes)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultSummary {
    pub provider_configured: bool,
    pub indexer_configured: bool,
    pub updated_at: u64,
}

pub fn redacted_summary(
    provider_configured: bool,
    indexer_configured: bool,
    updated_at: u64,
) -> VaultSummary {
    VaultSummary {
        provider_configured,
        indexer_configured,
        updated_at,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestConnectionResult {
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub user_id: String,
    pub action: String,
    pub ok: bool,
    pub source_ip: String,
    pub at: u64,
    #[serde(default)]
    pub subject_user_id: Option<String>,
    #[serde(default)]
    pub details: Option<String>,
}

pub const UNKNOWN_SOURCE_IP: &str = "unknown";

pub fn sanitize_source_ip(raw: Option<&str>) -> String {
    raw.and_then(|value| value.parse::<std::net::IpAddr>().ok())
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| UNKNOWN_SOURCE_IP.to_string())
}

pub fn audit_event(user_id: &str, action: &str, ok: bool, source_ip: &str, now: u64) -> AuditEvent {
    AuditEvent {
        user_id: user_id.to_string(),
        action: action.to_string(),
        ok,
        source_ip: sanitize_source_ip(Some(source_ip)),
        at: now,
        subject_user_id: None,
        details: None,
    }
}

pub fn audit_event_extended(
    user_id: &str,
    action: &str,
    ok: bool,
    source_ip: &str,
    now: u64,
    subject_user_id: Option<&str>,
    details: serde_json::Value,
) -> AuditEvent {
    AuditEvent {
        subject_user_id: subject_user_id.map(str::to_string),
        details: Some(details.to_string()),
        ..audit_event(user_id, action, ok, source_ip, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn randomness_unavailable_is_503_service_unavailable() {
        let err = VaultError::RandomnessUnavailable;
        assert_eq!(err.to_string(), "vault unavailable");
        let api = crate::api_error::ApiError::from(err);
        assert_eq!(
            (api.code, api.status, api.retryable),
            ("service_unavailable", 503, true)
        );
        assert_eq!(api.message, "service unavailable");
        assert_eq!(
            VaultError::from(crate::random::CryptoError::RandomnessUnavailable),
            VaultError::RandomnessUnavailable
        );
    }

    #[test]
    fn source_ip_sanitizer_keeps_only_canonical_ip_literals() {
        assert_eq!(sanitize_source_ip(Some("198.51.100.9")), "198.51.100.9");
        assert_eq!(sanitize_source_ip(Some("2001:db8::1")), "2001:db8::1");
        assert_eq!(
            sanitize_source_ip(Some("2001:DB8:0:0:0:0:0:1")),
            "2001:db8::1"
        );
        assert_eq!(
            sanitize_source_ip(Some("::ffff:198.51.100.9")),
            "::ffff:198.51.100.9"
        );
        let hostile = [
            "198.51.100.9\nFORGED ok=true",
            "198.51.100.9\r\n",
            "198.51.100.9\0",
            "198.51.100.9, 203.0.113.1",
            " 198.51.100.9",
            "198.51.100.9 ",
            "fe80::1%eth0",
            "999.1.1.1",
            "<script>alert(1)</script>",
            "'; DROP TABLE audit_log;--",
            "\u{202e}198.51.100.9",
            "",
            "unknown",
        ];
        for raw in hostile {
            assert_eq!(sanitize_source_ip(Some(raw)), "unknown", "{raw:?}");
        }
        assert_eq!(sanitize_source_ip(Some(&"1".repeat(4096))), "unknown");
        assert_eq!(sanitize_source_ip(None), "unknown");
    }

    #[test]
    fn audit_event_never_stores_a_hostile_source_ip() {
        let ev = audit_event("u1", "vault.update", true, "203.0.113.7\nINJECTED", 7);
        assert_eq!(ev.source_ip, "unknown");
        let ev = audit_event("u1", "vault.update", true, "203.0.113.7", 7);
        assert_eq!(ev.source_ip, "203.0.113.7");
    }

    struct EmptyDns;
    impl DnsResolver for EmptyDns {
        fn resolve(&self, _host: &str) -> Vec<IpAddr> {
            vec![]
        }
    }

    struct ListDns(Vec<IpAddr>);
    impl DnsResolver for ListDns {
        fn resolve(&self, _host: &str) -> Vec<IpAddr> {
            self.0.clone()
        }
    }

    #[test]
    fn unresolvable_host_rejected() {
        let c = ProviderConfig {
            host: "nope.example.com".into(),
            port: 119,
            tls: false,
            username: "u".into(),
            password: "p".into(),
            max_connections: 2,
            allow_insecure_plaintext: true,
        };
        assert!(c.validate(&EmptyDns).is_err());
    }

    #[test]
    fn validated_target_retains_only_a_bounded_address_prefix_after_checking_all() {
        let config = ProviderConfig {
            host: "news.example.com".into(),
            port: 119,
            tls: false,
            username: "u".into(),
            password: "p".into(),
            max_connections: 2,
            allow_insecure_plaintext: true,
        };
        let public = ListDns(vec![
            "8.8.8.8".parse().unwrap(),
            "1.1.1.1".parse().unwrap(),
            "9.9.9.9".parse().unwrap(),
            "4.2.2.1".parse().unwrap(),
            "208.67.222.222".parse().unwrap(),
        ]);
        let target = config.validate(&public).unwrap();
        assert_eq!(target.addresses().len(), MAX_DIAL_ADDRESSES);

        let forbidden_after_prefix = ListDns(vec![
            "8.8.8.8".parse().unwrap(),
            "1.1.1.1".parse().unwrap(),
            "9.9.9.9".parse().unwrap(),
            "4.2.2.1".parse().unwrap(),
            "10.0.0.1".parse().unwrap(),
        ]);
        assert!(config.validate(&forbidden_after_prefix).is_err());
    }

    #[test]
    fn ipv6_remote_blocked() {
        for host in ["::1", "fe80::1", "fc00::1", "ff02::1"] {
            let c = ProviderConfig {
                host: host.into(),
                port: 119,
                tls: false,
                username: "u".into(),
                password: "p".into(),
                max_connections: 2,
                allow_insecure_plaintext: true,
            };
            assert!(c.validate(&EmptyDns).is_err(), "blocked: {host}");
        }
    }

    struct PublicDns;
    impl DnsResolver for PublicDns {
        fn resolve(&self, _host: &str) -> Vec<IpAddr> {
            vec!["93.184.216.34".parse().unwrap()]
        }
    }

    #[test]
    fn plaintext_password_rejected_without_explicit_opt_in() {
        let denied = ProviderConfig {
            host: "news.example.com".into(),
            port: 119,
            tls: false,
            username: "u".into(),
            password: "p".into(),
            max_connections: 2,
            allow_insecure_plaintext: false,
        };
        assert!(denied.validate(&PublicDns).is_err());
        assert!(!denied.insecure_plaintext_acknowledged());
        assert_eq!(denied.audit_action(), "vault.update");

        let acknowledged = ProviderConfig {
            allow_insecure_plaintext: true,
            ..denied.clone()
        };
        assert!(acknowledged.validate(&PublicDns).is_ok());
        assert!(acknowledged.insecure_plaintext_acknowledged());
        assert_eq!(acknowledged.audit_action(), INSECURE_PLAINTEXT_AUDIT_ACTION);

        let tls = ProviderConfig {
            tls: true,
            allow_insecure_plaintext: false,
            ..denied.clone()
        };
        assert!(tls.validate(&PublicDns).is_ok());
        assert!(!tls.insecure_plaintext_acknowledged());
    }

    #[test]
    fn debug_redacts_credential_material() {
        let provider = ProviderConfig {
            host: "news.example.com".into(),
            port: 563,
            tls: true,
            username: "u".into(),
            password: "super-secret-pw".into(),
            max_connections: 2,
            allow_insecure_plaintext: false,
        };
        let dumped = format!("{provider:?}");
        assert!(
            !dumped.contains("super-secret-pw"),
            "password leaked: {dumped}"
        );
        assert!(
            dumped.contains("<redacted>"),
            "no redaction marker: {dumped}"
        );

        let indexer = IndexerConfig {
            url: "https://news.example.com/api".into(),
            api_key: "super-secret-key".into(),
        };
        let dumped = format!("{indexer:?}");
        assert!(
            !dumped.contains("super-secret-key"),
            "api key leaked: {dumped}"
        );
        assert!(
            dumped.contains("<redacted>"),
            "no redaction marker: {dumped}"
        );
    }

    fn unwrap_dek(kek: &[u8; 32], user_id: &str, blob: &VaultBlob) -> Vec<u8> {
        let cipher = Aes256Gcm::new_from_slice(kek).expect("kek cipher");
        let wrap_nonce: [u8; 12] = crate::b64::decode(&blob.dek_wrapped_nonce_b64url)
            .expect("wrap nonce")
            .try_into()
            .expect("wrap nonce length");
        let wrapped = crate::b64::decode(&blob.dek_wrapped_b64url).expect("wrapped dek");
        cipher
            .decrypt(
                &Nonce::from(wrap_nonce),
                Payload {
                    msg: &wrapped,
                    aad: dek_aad(user_id, blob.kek_version).as_bytes(),
                },
            )
            .expect("unwrap dek")
    }

    #[test]
    fn encrypt_vault_randomness_differs_per_call() {
        let kek = [0x11u8; 32];
        let a = encrypt_vault(&kek, 1, "user-1", b"secret").expect("encrypt");
        let b = encrypt_vault(&kek, 1, "user-1", b"secret").expect("encrypt");
        assert_ne!(
            a.dek_wrapped_nonce_b64url, b.dek_wrapped_nonce_b64url,
            "wrap nonce must be fresh per call"
        );
        assert_ne!(
            a.payload_nonce_b64url, b.payload_nonce_b64url,
            "payload nonce must be fresh per call"
        );
        assert_ne!(
            a.dek_wrapped_b64url, b.dek_wrapped_b64url,
            "wrapped DEK must differ per call"
        );
        let zero_nonce = crate::b64::encode(&[0u8; 12]);
        for blob in [&a, &b] {
            assert_ne!(blob.dek_wrapped_nonce_b64url, zero_nonce);
            assert_ne!(blob.payload_nonce_b64url, zero_nonce);
        }
        let dek_a = unwrap_dek(&kek, "user-1", &a);
        let dek_b = unwrap_dek(&kek, "user-1", &b);
        assert_ne!(dek_a, [0u8; 32], "DEK must not be the zero buffer");
        assert_ne!(dek_b, [0u8; 32], "DEK must not be the zero buffer");
        assert_ne!(dek_a, dek_b, "DEK must be fresh per call");
    }

    #[test]
    fn rewrap_dek_uses_fresh_wrap_nonce() {
        let old_kek = [0x11u8; 32];
        let new_kek = [0x33u8; 32];
        let blob = encrypt_vault(&old_kek, 1, "user-1", b"secret").expect("encrypt");
        let rotated = rewrap_dek(&old_kek, &new_kek, 2, "user-1", &blob).expect("rewrap");
        assert_ne!(
            rotated.dek_wrapped_nonce_b64url, blob.dek_wrapped_nonce_b64url,
            "re-wrap must use a fresh nonce, never reuse the old one"
        );
        assert_ne!(
            rotated.dek_wrapped_nonce_b64url,
            crate::b64::encode(&[0u8; 12])
        );
        assert_ne!(rotated.dek_wrapped_b64url, blob.dek_wrapped_b64url);
    }

    #[test]
    fn malformed_stored_blobs_are_classified_as_corrupt_at_the_vault_boundary() {
        let kek = [0x11u8; 32];
        let new_kek = [0x33u8; 32];
        for field in [
            "dek_wrapped_nonce_b64url",
            "dek_wrapped_b64url",
            "payload_nonce_b64url",
            "payload_b64url",
        ] {
            let mut blob = encrypt_vault(&kek, 1, "user-1", b"secret").expect("encrypt");
            match field {
                "dek_wrapped_nonce_b64url" => blob.dek_wrapped_nonce_b64url = "!".into(),
                "dek_wrapped_b64url" => blob.dek_wrapped_b64url = "!".into(),
                "payload_nonce_b64url" => blob.payload_nonce_b64url = "!".into(),
                "payload_b64url" => blob.payload_b64url = "!".into(),
                _ => unreachable!(),
            }
            assert_eq!(
                decrypt_vault(&kek, "user-1", &blob),
                Err(VaultError::CorruptStoredData),
                "field {field} must classify as corrupt stored data"
            );
        }
        let mut short_nonce = encrypt_vault(&kek, 1, "user-1", b"secret").expect("encrypt");
        short_nonce.payload_nonce_b64url = crate::b64::encode(&[0u8; 5]);
        assert_eq!(
            decrypt_vault(&kek, "user-1", &short_nonce),
            Err(VaultError::CorruptStoredData)
        );

        let mut short_wrapped_nonce = encrypt_vault(&kek, 1, "user-1", b"secret").expect("encrypt");
        short_wrapped_nonce.dek_wrapped_nonce_b64url = crate::b64::encode(&[0u8; 5]);
        assert_eq!(
            decrypt_vault(&kek, "user-1", &short_wrapped_nonce),
            Err(VaultError::CorruptStoredData)
        );

        let mut short_rewrap_nonce = encrypt_vault(&kek, 1, "user-1", b"secret").expect("encrypt");
        short_rewrap_nonce.dek_wrapped_nonce_b64url = crate::b64::encode(&[0u8; 5]);
        assert!(matches!(
            rewrap_dek(&kek, &new_kek, 2, "user-1", &short_rewrap_nonce),
            Err(VaultError::CorruptStoredData)
        ));

        let mut malformed_wrap = encrypt_vault(&kek, 1, "user-1", b"secret").expect("encrypt");
        malformed_wrap.dek_wrapped_nonce_b64url = "!".into();
        assert!(matches!(
            rewrap_dek(&kek, &new_kek, 2, "user-1", &malformed_wrap),
            Err(VaultError::CorruptStoredData)
        ));
        let mut malformed_wrapped = encrypt_vault(&kek, 1, "user-1", b"secret").expect("encrypt");
        malformed_wrapped.dek_wrapped_b64url = "!".into();
        assert!(matches!(
            rewrap_dek(&kek, &new_kek, 2, "user-1", &malformed_wrapped),
            Err(VaultError::CorruptStoredData)
        ));
    }

    #[test]
    fn http_indexer_url_rejected_for_public_host() {
        let plaintext = IndexerConfig {
            url: "http://news.example.com/api".into(),
            api_key: "idx-key".into(),
        };
        assert!(plaintext.validate(&PublicDns).is_err());
        let encrypted = IndexerConfig {
            url: "https://news.example.com/api".into(),
            api_key: "idx-key".into(),
        };
        assert!(encrypted.validate(&PublicDns).is_ok());
    }
}
