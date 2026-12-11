use std::borrow::Cow;
use std::net::{IpAddr, Ipv6Addr};

use nntune_ssrf_guard::ip_is_forbidden;

use crate::indexer_fetch::host_shape_ok;
use crate::nzb_intake::MAX_NZB_BYTES;

pub const FETCH_TIMEOUT_MS: u64 = 10_000;
pub const MAX_REDIRECTS: u32 = 3;
const ALLOWED_FETCH_PORT: u16 = 443;
pub(crate) const MAX_FETCH_URL_BYTES: usize = 8 * 1024;

pub(crate) fn valid_url_text(url: &str) -> bool {
    let invalid_char = |c: char| c == '\\' || c.is_whitespace() || c.is_control();
    url.len() <= MAX_FETCH_URL_BYTES && !url.chars().any(invalid_char)
}

pub trait DnsResolver {
    fn resolve(&self, host: &str) -> Vec<IpAddr>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchConfig {
    pub allowed_hosts: Vec<String>,
    pub timeout_ms: u64,
    pub max_redirects: u32,
    pub max_bytes: usize,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            allowed_hosts: Vec::new(),
            timeout_ms: FETCH_TIMEOUT_MS,
            max_redirects: MAX_REDIRECTS,
            max_bytes: MAX_NZB_BYTES,
        }
    }
}

impl FetchConfig {
    pub fn allowlist_from_env(raw: &str) -> Vec<String> {
        raw.split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(str::to_string)
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchRejection {
    BadScheme,
    MalformedUrl,
    EmbeddedCredentials,
    HostNotAllowlisted,
    ForbiddenAddress,
    UnresolvableHost,
    TooManyRedirects,
    Timeout,
    TooLarge,
    UpstreamStatus(u16),
}

impl FetchRejection {
    pub fn code(&self) -> &'static str {
        match self {
            FetchRejection::BadScheme => "nzb_fetch_bad_scheme",
            FetchRejection::MalformedUrl => "nzb_fetch_malformed_url",
            FetchRejection::EmbeddedCredentials => "nzb_fetch_embedded_credentials",
            FetchRejection::HostNotAllowlisted => "nzb_fetch_host_not_allowlisted",
            FetchRejection::ForbiddenAddress => "nzb_fetch_forbidden_address",
            FetchRejection::UnresolvableHost => "nzb_fetch_unresolvable_host",
            FetchRejection::TooManyRedirects => "nzb_fetch_too_many_redirects",
            FetchRejection::Timeout => "nzb_fetch_timeout",
            FetchRejection::TooLarge => "nzb_fetch_too_large",
            FetchRejection::UpstreamStatus(_) => "nzb_fetch_upstream_status",
        }
    }

    pub fn http_status(&self) -> u16 {
        match self {
            FetchRejection::BadScheme
            | FetchRejection::MalformedUrl
            | FetchRejection::EmbeddedCredentials
            | FetchRejection::UnresolvableHost
            | FetchRejection::TooManyRedirects => 400,
            FetchRejection::HostNotAllowlisted | FetchRejection::ForbiddenAddress => 403,
            FetchRejection::Timeout => 504,
            FetchRejection::TooLarge => 413,
            FetchRejection::UpstreamStatus(_) => 502,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedUrl {
    pub url: String,
    pub host: String,
    pub addresses: Vec<IpAddr>,
}

pub trait FetchTransport {
    fn get(&mut self, url: &str) -> Result<RawResponse, FetchRejection>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawResponse {
    pub status: u16,
    pub location: Option<String>,
    pub chunks: Vec<BodyChunk>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyChunk {
    pub delay_ms: u64,
    pub bytes: Vec<u8>,
}

fn split_authority(url: &str) -> Result<&str, FetchRejection> {
    if url.is_empty() {
        return Err(FetchRejection::MalformedUrl);
    }
    let Some(scheme_end) = url.find("://") else {
        return Err(FetchRejection::MalformedUrl);
    };
    if &url[..scheme_end] != "https" {
        return Err(FetchRejection::BadScheme);
    }
    let after = &url[scheme_end + "://".len()..];
    let authority = after.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(FetchRejection::MalformedUrl);
    }
    Ok(authority)
}

fn split_host(authority: &str) -> Result<String, FetchRejection> {
    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some(bracket_end) = bracketed.find(']') else {
            return Err(FetchRejection::MalformedUrl);
        };
        let host = &bracketed[..bracket_end];
        let rest = &bracketed[bracket_end + 1..];
        if host.parse::<Ipv6Addr>().is_err() {
            return Err(FetchRejection::MalformedUrl);
        }
        if let Some(digits) = rest.strip_prefix(':') {
            check_port(digits)?;
        } else if !rest.is_empty() {
            return Err(FetchRejection::MalformedUrl);
        }
        return Ok(host.to_string());
    }
    if authority.chars().filter(|&c| c == ':').count() > 1 {
        // Unbracketed colons can only be a bare IPv6 literal, which the
        // authority grammar forbids (RFC 3986: literals need brackets).
        return Err(FetchRejection::MalformedUrl);
    }
    match authority.split_once(':') {
        None => Ok(authority.to_string()),
        Some((host, digits)) => {
            if host.is_empty() {
                return Err(FetchRejection::MalformedUrl);
            }
            check_port(digits)?;
            Ok(host.to_string())
        }
    }
}

fn check_port(digits: &str) -> Result<(), FetchRejection> {
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(FetchRejection::MalformedUrl);
    }
    match digits.parse::<u16>() {
        Ok(ALLOWED_FETCH_PORT) => Ok(()),
        Ok(_) => Err(FetchRejection::MalformedUrl),
        Err(_) => Err(FetchRejection::MalformedUrl),
    }
}

fn host_allowlisted(host: &str, config: &FetchConfig) -> bool {
    config
        .allowed_hosts
        .iter()
        .any(|entry| entry.to_ascii_lowercase() == host)
}

pub fn validate_fetch_url(
    url: &str,
    config: &FetchConfig,
    dns: &dyn DnsResolver,
) -> Result<ValidatedUrl, FetchRejection> {
    if !valid_url_text(url) {
        return Err(FetchRejection::MalformedUrl);
    }
    let authority = split_authority(url)?;
    if authority.contains('@') {
        return Err(FetchRejection::EmbeddedCredentials);
    }
    let raw_host = split_host(authority)?;
    let lower = raw_host.to_ascii_lowercase();
    let host = lower.strip_suffix('.').unwrap_or(&lower);
    if host.parse::<IpAddr>().is_err() && !host_shape_ok(host) {
        return Err(FetchRejection::MalformedUrl);
    }
    if !host_allowlisted(host, config) {
        return Err(FetchRejection::HostNotAllowlisted);
    }
    let addresses = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => dns.resolve(host),
    };
    if addresses.is_empty() {
        return Err(FetchRejection::UnresolvableHost);
    }
    if addresses.iter().any(ip_is_forbidden) {
        return Err(FetchRejection::ForbiddenAddress);
    }
    Ok(ValidatedUrl {
        url: url.to_string(),
        host: host.to_string(),
        addresses,
    })
}

fn resolve_location(current_host: &str, location: &str) -> Result<String, FetchRejection> {
    if !valid_url_text(location) {
        return Err(FetchRejection::MalformedUrl);
    }
    if let Some(rest) = location.strip_prefix("//") {
        if rest.is_empty() {
            return Err(FetchRejection::MalformedUrl);
        }
        return Ok(format!("https:{location}"));
    }
    if location.starts_with('/') {
        return Ok(format!(
            "https://{}{location}",
            bracket_ipv6_host(current_host)
        ));
    }
    if location.contains("://") {
        return Ok(location.to_string());
    }
    Err(FetchRejection::MalformedUrl)
}

fn bracket_ipv6_host(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

pub fn fetch_nzb(
    url: &str,
    config: &FetchConfig,
    dns: &dyn DnsResolver,
    transport: &mut dyn FetchTransport,
) -> Result<Vec<u8>, FetchRejection> {
    let mut current = Cow::Borrowed(url);
    let mut followed: u32 = 0;
    let mut elapsed: u64 = 0;
    loop {
        let target = validate_fetch_url(&current, config, dns)?;
        let response = transport.get(&current)?;
        for chunk in &response.chunks {
            elapsed = elapsed.saturating_add(chunk.delay_ms);
            if elapsed >= config.timeout_ms {
                return Err(FetchRejection::Timeout);
            }
        }
        match response.status {
            200..=299 => {
                let mut body = Vec::new();
                for chunk in &response.chunks {
                    if chunk.bytes.len() > config.max_bytes - body.len() {
                        return Err(FetchRejection::TooLarge);
                    }
                    body.extend_from_slice(&chunk.bytes);
                }
                return Ok(body);
            }
            status if is_redirect(status) => {
                let Some(location) = response.location else {
                    return Err(FetchRejection::UpstreamStatus(status));
                };
                if followed >= config.max_redirects.min(MAX_REDIRECTS) {
                    return Err(FetchRejection::TooManyRedirects);
                }
                followed += 1;
                current = Cow::Owned(resolve_location(&target.host, &location)?);
            }
            status => return Err(FetchRejection::UpstreamStatus(status)),
        }
    }
}

pub fn url_host_for_log(url: &str) -> String {
    const PLACEHOLDER: &str = "invalid";
    parse_log_host(url).unwrap_or_else(|| PLACEHOLDER.to_string())
}

fn parse_log_host(url: &str) -> Option<String> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() {
        return None;
    }
    let mut authority_parts = rest.splitn(2, ['/', '?', '#']);
    let authority = authority_parts.next()?;
    if authority.is_empty()
        || authority_parts
            .next()
            .is_some_and(|suffix| suffix.contains('@'))
    {
        return None;
    }
    let hostport = authority.rsplit('@').next()?;
    if hostport.is_empty() {
        return None;
    }
    if let Some(bracketed) = hostport.strip_prefix('[') {
        let (inside, suffix) = bracketed.split_once(']')?;
        if inside.is_empty() || !valid_log_port_suffix(suffix) {
            return None;
        }
        return Some(inside.to_ascii_lowercase());
    }
    let host = if hostport.chars().filter(|&c| c == ':').count() == 1 {
        let (host, port) = hostport.split_once(':')?;
        if host.is_empty() || !valid_log_port(port) {
            return None;
        }
        host.to_ascii_lowercase()
    } else {
        hostport.to_ascii_lowercase()
    };
    let host = host.strip_suffix('.').unwrap_or(&host);
    if host.is_empty() {
        return None;
    }
    Some(host.to_string())
}

pub(crate) fn valid_log_port_suffix(suffix: &str) -> bool {
    suffix.is_empty() || suffix.strip_prefix(':').is_some_and(valid_log_port)
}

pub(crate) fn valid_log_port(port: &str) -> bool {
    !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    struct NoDns;
    impl DnsResolver for NoDns {
        fn resolve(&self, _host: &str) -> Vec<IpAddr> {
            vec![]
        }
    }

    #[test]
    fn explicit_non_443_port_is_malformed() {
        let cfg = FetchConfig {
            allowed_hosts: FetchConfig::allowlist_from_env("nzb.example,nzb..example"),
            ..FetchConfig::default()
        };
        assert_eq!(
            validate_fetch_url("https://nzb.example:8080/x.nzb", &cfg, &NoDns),
            Err(FetchRejection::MalformedUrl)
        );
        assert_eq!(
            validate_fetch_url("https://nzb.example:65536/x.nzb", &cfg, &NoDns),
            Err(FetchRejection::MalformedUrl)
        );
        for url in [
            "https://nzb.example:+443/x.nzb",
            "https://[nzb.example]/x.nzb",
            "https://nzb..example/x.nzb",
            &format!("https://nzb.example/{}", "a".repeat(MAX_FETCH_URL_BYTES)),
        ] {
            let result = validate_fetch_url(url, &cfg, &PublicDns);
            assert_eq!(result, Err(FetchRejection::MalformedUrl));
        }
    }

    struct PublicDns;
    impl DnsResolver for PublicDns {
        fn resolve(&self, _host: &str) -> Vec<IpAddr> {
            vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]
        }
    }

    struct ScriptedTransport {
        responses: Vec<RawResponse>,
    }
    impl FetchTransport for ScriptedTransport {
        fn get(&mut self, _url: &str) -> Result<RawResponse, FetchRejection> {
            Ok(self.responses.remove(0))
        }
    }

    fn delayed(status: u16, location: Option<&str>, delay_ms: u64, bytes: &[u8]) -> RawResponse {
        RawResponse {
            status,
            location: location.map(str::to_string),
            chunks: vec![BodyChunk {
                delay_ms,
                bytes: bytes.to_vec(),
            }],
        }
    }

    #[test]
    fn total_timeout_spans_redirect_hops() {
        let cfg = FetchConfig {
            allowed_hosts: vec!["nzb.example".to_string()],
            timeout_ms: 1_000,
            ..FetchConfig::default()
        };
        let url = "https://nzb.example/a.nzb";

        let mut transport = ScriptedTransport {
            responses: vec![
                delayed(302, Some("https://nzb.example/final.nzb"), 900, b""),
                delayed(200, None, 900, b"<nzb/>"),
            ],
        };
        assert_eq!(
            fetch_nzb(url, &cfg, &PublicDns, &mut transport),
            Err(FetchRejection::Timeout)
        );

        let mut transport = ScriptedTransport {
            responses: vec![
                delayed(302, Some("https://nzb.example/final.nzb"), 400, b""),
                delayed(200, None, 400, b"<nzb/>"),
            ],
        };
        assert_eq!(
            fetch_nzb(url, &cfg, &PublicDns, &mut transport),
            Ok(b"<nzb/>".to_vec())
        );
    }

    #[test]
    fn path_absolute_location_with_url_in_query_stays_on_current_host() {
        assert_eq!(
            resolve_location("nzb.example", "/dl?src=https://cdn.example/x"),
            Ok("https://nzb.example/dl?src=https://cdn.example/x".to_string())
        );
        let oversized = format!("/{}", "a".repeat(MAX_FETCH_URL_BYTES));
        for location in [oversized.as_str(), r"/a\b", "/a\0b"] {
            assert!(resolve_location("nzb.example", location).is_err());
        }
    }

    #[test]
    fn log_host_rejects_whitespace_and_control() {
        for evil in [
            "https://nzb.example\n.evil.example/x.nzb",
            "https://nzb.example\r\n.evil.example/x.nzb",
            "https://nzb.example\tevil/x.nzb",
            "https://nzb.example evil/x.nzb",
            "https://nzb.example\x00/x.nzb",
            "https://nzb.example\x7f/x.nzb",
            "https://user:pass@nzb.example\x01/x.nzb",
        ] {
            assert_eq!(url_host_for_log(evil), "invalid", "input: {evil:?}");
        }
        for malformed in [
            "https://APIKEY:secret?x@evil.example/path",
            "https://APIKEY:secret#x@evil.example/path",
            "https://user:SECRET@nzb.example:invalid/x",
            "https://user:SECRET@[2001:db8::1]:+443/x",
            "https://user:12345/ss@nzb.example/x",
            "https://apikey/ss@nzb.example/x",
            "https://apikey:12345/ss@nzb.example/x",
            "https://apikey/ss@",
            "https://nzb.example/get?email=a@b",
            "https://nzb.example/x#section@2",
        ] {
            assert_eq!(
                url_host_for_log(malformed),
                "invalid",
                "input: {malformed:?}"
            );
        }
        assert_eq!(
            url_host_for_log("https://nzb.example/get/abc.nzb"),
            "nzb.example"
        );
        assert_eq!(
            url_host_for_log("https://user:SECRET@nzb.example:443/x"),
            "nzb.example"
        );
        assert_eq!(
            url_host_for_log("https://user:SECRET@[2001:db8::1]:443/x"),
            "2001:db8::1"
        );
        assert_eq!(
            url_host_for_log("https://nzb.example/get?email=a%40b"),
            "nzb.example"
        );
        assert_eq!(
            url_host_for_log("https://nzb.example/@user/x.nzb"),
            "invalid"
        );
    }
}
