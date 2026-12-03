//! Music-source settings: base URL + API key, plus client limits.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::MusicSourceError;

/// Per-request timeout default (the transport enforces it).
pub const DEFAULT_TIMEOUT_MS: u32 = 15_000;
/// Attempts per idempotent call, first try included.
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
/// Simultaneous source jobs per key. The owner default is one.
pub const DEFAULT_MAX_CONCURRENT_JOBS: u32 = 1;
/// Job quality code for lossless 16-bit FLAC.
pub const DEFAULT_QUALITY: u8 = 6;

/// The source API key. It is never printed: `Debug` is redacted, there is
/// no `Display` or `Serialize`, and the only accessor builds the header.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(key: impl Into<String>) -> Result<Self, MusicSourceError> {
        let key = key.into();
        if key.is_empty() || key.len() > 512 {
            return Err(MusicSourceError::InvalidConfig(
                "api key must be 1..=512 bytes",
            ));
        }
        if !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(MusicSourceError::InvalidConfig(
                "api key must be printable ASCII",
            ));
        }
        Ok(Self(key))
    }

    /// `Authorization` header value.
    pub fn bearer_header(&self) -> String {
        format!("Bearer {}", self.0)
    }

    /// Raw key bytes, for callback HMAC verification only.
    pub fn hmac_key(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

/// Validated client settings. `Debug` hides the base URL and the key.
#[derive(Clone, PartialEq, Eq)]
pub struct MusicSourceConfig {
    base_url: String,
    api_key: ApiKey,
    timeout_ms: u32,
    max_attempts: u32,
    max_concurrent_jobs: u32,
    quality: u8,
}

impl std::fmt::Debug for MusicSourceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MusicSourceConfig")
            .field("base_url", &"<redacted>")
            .field("api_key", &self.api_key)
            .field("timeout_ms", &self.timeout_ms)
            .field("max_attempts", &self.max_attempts)
            .field("max_concurrent_jobs", &self.max_concurrent_jobs)
            .finish()
    }
}

impl MusicSourceConfig {
    /// Build from the two operator settings with default limits.
    pub fn from_settings(base_url: &str, api_key: &str) -> Result<Self, MusicSourceError> {
        Ok(Self {
            base_url: validate_base_url(base_url)?,
            api_key: ApiKey::new(api_key)?,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            max_concurrent_jobs: DEFAULT_MAX_CONCURRENT_JOBS,
            quality: DEFAULT_QUALITY,
        })
    }

    /// Override limits. Out-of-range values are clamped, not rejected
    /// (1..=120 s, 1..=5 attempts, 1..=16 jobs), so a typo cannot hammer the source.
    pub fn with_limits(
        mut self,
        timeout_ms: u32,
        max_attempts: u32,
        max_concurrent_jobs: u32,
    ) -> Self {
        self.timeout_ms = timeout_ms.clamp(1_000, 120_000);
        self.max_attempts = max_attempts.clamp(1, 5);
        self.max_concurrent_jobs = max_concurrent_jobs.clamp(1, 16);
        self
    }

    /// Override the source's quality code sent with each job start.
    pub fn with_quality(mut self, quality: u8) -> Self {
        self.quality = quality;
        self
    }

    /// Quality code sent with each job start (default
    /// [`DEFAULT_QUALITY`], lossless 16-bit FLAC).
    pub fn quality(&self) -> u8 {
        self.quality
    }

    /// `https://host[:port][/prefix]` without a trailing slash.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn api_key(&self) -> &ApiKey {
        &self.api_key
    }

    /// Per-request timeout the transport must enforce (1..=120 s).
    pub fn timeout_ms(&self) -> u32 {
        self.timeout_ms
    }

    /// Attempts per retryable call, first try included (1..=5).
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// Simultaneous source jobs per key the caller's queue allows (1..=16).
    pub fn max_concurrent_jobs(&self) -> u32 {
        self.max_concurrent_jobs
    }
}

/// Accept only `https://host[:port][/path]`: no userinfo, query, fragment,
/// whitespace or a non-public IP literal host.
fn validate_base_url(raw: &str) -> Result<String, MusicSourceError> {
    let bad = |why| Err(MusicSourceError::InvalidConfig(why));
    let Some(rest) = raw.strip_prefix("https://") else {
        return bad("base url must start with https://");
    };
    if raw.len() > 2048 || !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return bad("base url must be printable ASCII without spaces");
    }
    if rest.contains(['@', '?', '#', '\\']) {
        return bad("base url must not carry userinfo, query or fragment");
    }
    let authority = rest.split('/').next().unwrap_or_default();
    check_authority(authority).map_err(MusicSourceError::InvalidConfig)?;
    Ok(raw.trim_end_matches('/').to_owned())
}

/// A source-issued signed file URL: https, printable ASCII, no userinfo or
/// fragment, public host. The query (the signature) is allowed.
pub(crate) fn signed_url_is_safe(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    raw.len() <= 4096
        && raw.bytes().all(|b| b.is_ascii_graphic())
        && !raw.contains(['#', '\\'])
        && !authority.contains('@')
        && check_authority(authority).is_ok()
}

/// Whether two `https://` URLs share an origin: host compared without case,
/// port defaulting to 443. Anything without a plain `https://host[:port]`
/// authority (userinfo, other schemes) never matches.
pub(crate) fn same_https_origin(a: &str, b: &str) -> bool {
    fn origin(raw: &str) -> Option<(String, u16)> {
        let rest = raw.strip_prefix("https://")?;
        let authority = rest.split(['/', '?', '#']).next()?;
        if authority.contains('@') {
            return None;
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.starts_with('[') || h.ends_with(']') => (h, p.parse().ok()?),
            _ => (authority, 443),
        };
        // An IPv6 literal has many spellings; compare its parsed form.
        let host = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            Some(v6) => format!("[{}]", v6.parse::<Ipv6Addr>().ok()?),
            None => host.to_ascii_lowercase(),
        };
        Some((host, port))
    }
    origin(a).is_some_and(|o| origin(b) == Some(o))
}

/// `host[:port]` must name a public DNS host or a public IP literal.
/// DNS names are strict LDH labels whose last label starts with a letter,
/// so nothing a WHATWG URL parser would read as an IPv4 address (`127.1`,
/// `0x7f.1`, trailing dots, percent-escapes) gets through as a name.
fn check_authority(authority: &str) -> Result<(), &'static str> {
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((host, rest)) if rest.is_empty() || rest.starts_with(':') => {
                (host, rest.strip_prefix(':'))
            }
            _ => return Err("url has a malformed IPv6 host"),
        },
        None => match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    if port.is_some_and(|p| {
        p.is_empty()
            || !p.bytes().all(|b| b.is_ascii_digit())
            || p.parse::<u16>().map_or(true, |p| p == 0)
    }) {
        return Err("url has a malformed port");
    }
    if authority.starts_with('[') {
        let ip = host
            .parse::<Ipv6Addr>()
            .map_err(|_| "url has a malformed IPv6 host")?;
        return match nntune_ssrf_guard::ip_is_forbidden(&IpAddr::V6(ip)) {
            true => Err("url host is not a public address"),
            false => Ok(()),
        };
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return match nntune_ssrf_guard::ip_is_forbidden(&IpAddr::V4(ip)) {
            true => Err("url host is not a public address"),
            false => Ok(()),
        };
    }
    let labels: Vec<&str> = host.split('.').collect();
    let ldh = |l: &&str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let tld_ok = labels
        .last()
        .is_some_and(|l| l.starts_with(|c: char| c.is_ascii_alphabetic()));
    if host.len() > 253 || labels.len() < 2 || !labels.iter().all(ldh) || !tld_ok {
        return Err("url host must be a public DNS name");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_https_hosts_and_strips_trailing_slash() {
        let c = MusicSourceConfig::from_settings("https://music.example.com/api/", "k-1").unwrap();
        assert_eq!(c.base_url(), "https://music.example.com/api");
        assert_eq!(c.max_concurrent_jobs(), 1);
        for ok in [
            "https://music.example.com:8443/x",
            "https://xn--80ak6aa92e.com",
            "https://[2606:4700::1]:443",
        ] {
            assert!(MusicSourceConfig::from_settings(ok, "k").is_ok(), "{ok}");
        }
        assert_eq!(c.api_key().bearer_header(), "Bearer k-1");
    }

    #[test]
    fn rejects_unsafe_base_urls() {
        for url in [
            "http://music.example.com",
            "https://user:pw@music.example.com",
            "https://music.example.com/?x=1",
            "https://music.example.com/#f",
            "https://127.0.0.1",
            "https://[::1]/",
            "https://198.51.100.7",
            "https://localhost",
            "https://intranet",
            "https://",
            "https://music.example.com/a b",
            // Shapes a WHATWG parser reads as IPv4, or that hide a host.
            "https://127.1",
            "https://0x7f.0x0.0x0.0x1",
            "https://100.64.0.1.",
            "https://music.example.com.",
            "https://%31%32%37.0.0.1",
            "https://music.example.com:99999",
            "https://music.example.com:0",
            "https://music.example.com:",
            "https://music.example.com:80:80",
            "https://[fe80::1%25eth0]",
            "https://[2606:4700::1]x",
            "https://-bad.example.com",
        ] {
            assert!(MusicSourceConfig::from_settings(url, "k").is_err(), "{url}");
        }
    }

    #[test]
    fn key_is_never_printed() {
        let c =
            MusicSourceConfig::from_settings("https://music.example.com", "s3cret-key").unwrap();
        assert!(!format!("{c:?}").contains("s3cret"));
        assert!(ApiKey::new("").is_err());
        assert!(ApiKey::new("has space").is_err());
    }

    #[test]
    fn limits_are_clamped() {
        let c = MusicSourceConfig::from_settings("https://music.example.com", "k")
            .unwrap()
            .with_limits(0, 99, 0);
        assert_eq!(
            (c.timeout_ms(), c.max_attempts(), c.max_concurrent_jobs()),
            (1_000, 5, 1)
        );
    }
}
