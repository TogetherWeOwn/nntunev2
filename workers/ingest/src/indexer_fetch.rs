use std::borrow::Cow;
use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

use nntune_ssrf_guard::ip_is_forbidden;

use crate::nzb_fetch::{valid_log_port, valid_log_port_suffix, valid_url_text};

pub const ALLOWED_INDEXER_PORT: u16 = 443;
pub const DIAL_TIMEOUT_MS: u64 = 5_000;
pub const FETCH_TIMEOUT_MS: u64 = 15_000;
pub const MAX_REDIRECTS: u32 = 3;
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

pub trait DnsResolver {
    fn resolve(&self, host: &str) -> Vec<IpAddr>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchConfig {
    pub dial_timeout_ms: u64,
    pub timeout_ms: u64,
    pub max_redirects: u32,
}

impl Default for FetchConfig {
    fn default() -> Self {
        Self {
            dial_timeout_ms: DIAL_TIMEOUT_MS,
            timeout_ms: FETCH_TIMEOUT_MS,
            max_redirects: MAX_REDIRECTS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchRejection {
    BadScheme,
    MalformedUrl,
    EmbeddedCredentials,
    PortNotAllowed,
    ForbiddenAddress,
    UnresolvableHost,
    TooManyRedirects,
    DialTimeout,
    Timeout,
    TooLarge,
    UpstreamStatus(u16),
}

impl FetchRejection {
    pub fn code(&self) -> &'static str {
        match self {
            FetchRejection::BadScheme => "indexer_fetch_bad_scheme",
            FetchRejection::MalformedUrl => "indexer_fetch_malformed_url",
            FetchRejection::EmbeddedCredentials => "indexer_fetch_embedded_credentials",
            FetchRejection::PortNotAllowed => "indexer_fetch_port_not_allowed",
            FetchRejection::ForbiddenAddress => "indexer_fetch_forbidden_address",
            FetchRejection::UnresolvableHost => "indexer_fetch_unresolvable_host",
            FetchRejection::TooManyRedirects => "indexer_fetch_too_many_redirects",
            FetchRejection::DialTimeout => "indexer_fetch_dial_timeout",
            FetchRejection::Timeout => "indexer_fetch_timeout",
            FetchRejection::TooLarge => "indexer_fetch_too_large",
            FetchRejection::UpstreamStatus(_) => "indexer_fetch_upstream_status",
        }
    }

    pub fn http_status(&self) -> u16 {
        match self {
            FetchRejection::BadScheme
            | FetchRejection::MalformedUrl
            | FetchRejection::EmbeddedCredentials
            | FetchRejection::UnresolvableHost
            | FetchRejection::TooManyRedirects => 400,
            FetchRejection::PortNotAllowed | FetchRejection::ForbiddenAddress => 403,
            FetchRejection::DialTimeout | FetchRejection::Timeout => 504,
            FetchRejection::TooLarge | FetchRejection::UpstreamStatus(_) => 502,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ValidatedTarget {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub addresses: Vec<IpAddr>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PinnedRequest {
    pub url: String,
    pub host: String,
    pub sni_host: String,
    pub port: u16,
    pub addresses: Vec<IpAddr>,
    pub dial_timeout_ms: u64,
}

impl fmt::Debug for ValidatedTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ValidatedTarget {{ host: {:?}, .. }}", self.host)
    }
}

impl fmt::Debug for PinnedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PinnedRequest {{ host: {:?}, .. }}", self.host)
    }
}

pub trait IndexerTransport {
    fn get(&mut self, request: &PinnedRequest) -> Result<RawResponse, FetchRejection>;
}

#[derive(Clone, PartialEq, Eq)]
pub struct RawResponse {
    pub status: u16,
    pub location: Option<String>,
    pub connect_delay_ms: u64,
    pub chunks: Vec<BodyChunk>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct BodyChunk {
    pub delay_ms: u64,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for RawResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RawResponse {{ status: {:?}, .. }}", self.status)
    }
}

/// Applied to every non-literal host before any DNS lookup — including
/// redirect `Location` hosts, which never pass through the vault — so bytes a
/// WHATWG parser treats as delimiters (`\`, `%`, controls, other non-LDH)
/// cannot smuggle a different host past the guard than the transport would
/// dial.
pub(crate) fn host_shape_ok(host: &str) -> bool {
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
    // Other URL parsers may interpret numeric final labels as IPv4.
    let last = host.rsplit('.').next().unwrap_or_default();
    let decimal = last.bytes().all(|b| b.is_ascii_digit());
    let hex = last.strip_prefix("0x");
    !host.starts_with('.')
        && !host.ends_with('.')
        && !host.contains("..")
        && !decimal
        && !hex.is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
        && host.split('.').all(|label| label.len() <= 63)
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn split_authority(url: &str) -> Result<Option<&str>, FetchRejection> {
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
    Ok(Some(authority))
}

fn split_host_port(authority: &str) -> Result<(String, u16), FetchRejection> {
    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some(bracket_end) = bracketed.find(']') else {
            return Err(FetchRejection::MalformedUrl);
        };
        let host = &bracketed[..bracket_end];
        let rest = &bracketed[bracket_end + 1..];
        if host.parse::<Ipv6Addr>().is_err() {
            return Err(FetchRejection::MalformedUrl);
        }
        let port = if rest.is_empty() {
            ALLOWED_INDEXER_PORT
        } else if let Some(digits) = rest.strip_prefix(':') {
            parse_port(digits)?
        } else {
            return Err(FetchRejection::MalformedUrl);
        };
        return check_port(host, port);
    }
    if authority.chars().filter(|&c| c == ':').count() > 1 {
        // Unbracketed colons can only be a bare IPv6 literal, which the
        // authority grammar forbids (RFC 3986: literals need brackets).
        return Err(FetchRejection::MalformedUrl);
    }
    match authority.split_once(':') {
        None => check_port(authority, ALLOWED_INDEXER_PORT),
        Some((host, digits)) => {
            if host.is_empty() {
                return Err(FetchRejection::MalformedUrl);
            }
            check_port(host, parse_port(digits)?)
        }
    }
}

fn parse_port(digits: &str) -> Result<u16, FetchRejection> {
    if digits.is_empty() || digits.starts_with('+') {
        return Err(FetchRejection::MalformedUrl);
    }
    digits.parse::<u16>().map_err(|_| {
        if digits.bytes().all(|b| b.is_ascii_digit()) {
            FetchRejection::PortNotAllowed
        } else {
            FetchRejection::MalformedUrl
        }
    })
}

fn check_port(host: &str, port: u16) -> Result<(String, u16), FetchRejection> {
    if port != ALLOWED_INDEXER_PORT {
        return Err(FetchRejection::PortNotAllowed);
    }
    Ok((host.to_string(), port))
}

pub fn validate_indexer_url(
    url: &str,
    _config: &FetchConfig,
    dns: &dyn DnsResolver,
) -> Result<ValidatedTarget, FetchRejection> {
    if !valid_url_text(url) {
        return Err(FetchRejection::MalformedUrl);
    }
    let authority = split_authority(url)?.unwrap_or_default();
    if authority.contains('@') {
        return Err(FetchRejection::EmbeddedCredentials);
    }
    let (raw_host, port) = split_host_port(authority)?;
    let host = raw_host.to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    if host.is_empty() {
        return Err(FetchRejection::MalformedUrl);
    }
    if host.parse::<IpAddr>().is_err() && !host_shape_ok(host) {
        return Err(FetchRejection::MalformedUrl);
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
    Ok(ValidatedTarget {
        url: url.to_string(),
        host: host.to_string(),
        port,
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
    if !location.starts_with('/') && location.contains("://") {
        return Ok(location.to_string());
    }
    if let Some(_path) = location.strip_prefix('/') {
        if current_host.parse::<Ipv6Addr>().is_ok() {
            return Ok(format!("https://[{current_host}]{location}"));
        }
        return Ok(format!("https://{current_host}{location}"));
    }
    Err(FetchRejection::MalformedUrl)
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

pub fn fetch_indexer(
    url: &str,
    config: &FetchConfig,
    dns: &dyn DnsResolver,
    transport: &mut dyn IndexerTransport,
) -> Result<Vec<u8>, FetchRejection> {
    let mut current = Cow::Borrowed(url);
    let mut followed: u32 = 0;
    let mut elapsed: u64 = 0;
    loop {
        let target = validate_indexer_url(&current, config, dns)?;
        let request = PinnedRequest {
            url: target.url,
            host: target.host.clone(),
            sni_host: target.host.clone(),
            port: target.port,
            addresses: target.addresses.clone(),
            dial_timeout_ms: config.dial_timeout_ms,
        };
        let response = transport.get(&request)?;
        if response.connect_delay_ms >= config.dial_timeout_ms {
            return Err(FetchRejection::DialTimeout);
        }
        elapsed = elapsed.saturating_add(response.connect_delay_ms);
        if elapsed >= config.timeout_ms {
            return Err(FetchRejection::Timeout);
        }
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
                    if chunk.bytes.len() > MAX_RESPONSE_BYTES - body.len() {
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
    valid_url_text(url).then_some(())?;
    let (scheme, rest) = url.split_once("://")?;
    let mut parts = rest.splitn(2, ['/', '?', '#']);
    let authority = parts.next()?;
    if scheme.is_empty()
        || authority.is_empty()
        || parts.next().is_some_and(|suffix| suffix.contains('@'))
    {
        return None;
    }
    let hostport = authority.rsplit('@').next()?;
    if hostport.is_empty() {
        return None;
    }
    if let Some(bracketed) = hostport.strip_prefix('[') {
        let (inside, suffix) = bracketed.split_once(']')?;
        if inside.parse::<Ipv6Addr>().is_err() || !valid_log_port_suffix(suffix) {
            return None;
        }
        return Some(inside.to_ascii_lowercase());
    }
    let host = if hostport.chars().filter(|&c| c == ':').count() == 1 {
        let (host, port) = hostport.split_once(':')?;
        if !valid_log_port(port) {
            return None;
        }
        host.to_ascii_lowercase()
    } else {
        hostport.to_ascii_lowercase()
    };
    let host = host.strip_suffix('.').unwrap_or(&host);
    if !host_shape_ok(host) {
        return None;
    }
    Some(host.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::net::Ipv4Addr;

    const PUBLIC_V4: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);
    const PUBLIC_V6: Ipv6Addr = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);

    struct NoDns;
    impl DnsResolver for NoDns {
        fn resolve(&self, _host: &str) -> Vec<IpAddr> {
            vec![]
        }
    }

    #[derive(Default)]
    struct FakeDns {
        map: HashMap<String, Vec<IpAddr>>,
        lookups: RefCell<Vec<String>>,
    }
    impl FakeDns {
        fn with(host: &str, addrs: &[IpAddr]) -> Self {
            let mut dns = Self::default();
            dns.map.insert(host.to_string(), addrs.to_vec());
            dns
        }
    }
    impl DnsResolver for FakeDns {
        fn resolve(&self, host: &str) -> Vec<IpAddr> {
            self.lookups.borrow_mut().push(host.to_string());
            self.map.get(host).cloned().unwrap_or_default()
        }
    }

    #[derive(Default)]
    struct FakeTransport {
        routes: HashMap<String, RawResponse>,
        dials: Vec<PinnedRequest>,
    }
    impl FakeTransport {
        fn serve(mut self, url: &str, response: RawResponse) -> Self {
            self.routes.insert(url.to_string(), response);
            self
        }
    }
    impl IndexerTransport for FakeTransport {
        fn get(&mut self, request: &PinnedRequest) -> Result<RawResponse, FetchRejection> {
            self.dials.push(request.clone());
            self.routes
                .get(&request.url)
                .cloned()
                .ok_or(FetchRejection::UpstreamStatus(404))
        }
    }

    fn ok(connect_delay_ms: u64, chunk_delay_ms: u64) -> RawResponse {
        RawResponse {
            status: 200,
            location: None,
            connect_delay_ms,
            chunks: vec![BodyChunk {
                delay_ms: chunk_delay_ms,
                bytes: b"ok".to_vec(),
            }],
        }
    }
    fn redirect(location: &str, connect_delay_ms: u64) -> RawResponse {
        RawResponse {
            status: 302,
            location: Some(location.to_string()),
            connect_delay_ms,
            chunks: vec![],
        }
    }

    #[test]
    fn malformed_urls_are_rejected_before_dns() {
        for host in [
            "[indexer.example]",
            "indexer.example:+443",
            "2130706433",
            "0x7f",
            &"a".repeat(64),
            r"127.0.0.1\x.evil.example",
            "indexer%2eexample",
            "indexer_example",
            ".indexer.example",
            "indexer..example",
            &format!("indexer.example/{}", "a".repeat(8192)),
        ] {
            let dns = FakeDns::with(host, &[IpAddr::V4(PUBLIC_V4)]);
            let url = format!("https://{host}/api");
            assert_eq!(
                validate_indexer_url(&url, &FetchConfig::default(), &dns),
                Err(FetchRejection::MalformedUrl),
                "host {host}"
            );
            assert!(dns.lookups.borrow().is_empty(), "no DNS for {host}");
        }
    }

    #[test]
    fn backslash_redirect_location_is_blocked_and_never_dialed() {
        let start = "https://indexer.example/api";
        let dns = FakeDns::with("indexer.example", &[IpAddr::V4(PUBLIC_V4)]);
        for location in [r"/a\b", "/a\0b", &"/a".repeat(4097)] {
            assert!(resolve_location("indexer.example", location).is_err());
        }
        let mut transport = FakeTransport::default().serve(start, redirect(r"/a\b", 5));
        assert_eq!(
            fetch_indexer(start, &FetchConfig::default(), &dns, &mut transport),
            Err(FetchRejection::MalformedUrl)
        );
        assert_eq!(transport.dials.len(), 1, "only the initial dial");
    }

    #[test]
    fn transport_diagnostics_omit_urls() {
        let start = "https://indexer.example/api?q=private-query&apikey=synthetic-key";
        let dns = FakeDns::with("indexer.example", &[IpAddr::V4(PUBLIC_V4)]);
        let cfg = FetchConfig {
            max_redirects: u32::MAX,
            ..FetchConfig::default()
        };
        let target = validate_indexer_url(start, &cfg, &dns).unwrap();
        let response = redirect(start, 5);
        let mut transport = FakeTransport::default().serve(start, response.clone());
        let _ = fetch_indexer(start, &cfg, &dns, &mut transport);
        assert_eq!(transport.dials.len(), MAX_REDIRECTS as usize + 1);
        let diagnostic = format!("{target:?} {:?} {response:?}", transport.dials[0]);
        assert!(!diagnostic.contains("private-query"));
        assert!(!diagnostic.contains("synthetic-key"));
        assert_eq!(url_host_for_log("https://[::1]:synthetic-key"), "invalid");
        assert_eq!(url_host_for_log("https://secret/path@host"), "invalid");
    }

    #[test]
    fn buffered_body_over_cap_is_rejected() {
        let url = "https://indexer.example/api";
        let dns = FakeDns::with("indexer.example", &[IpAddr::V4(PUBLIC_V4)]);
        let mut response = ok(1, 1);
        response.chunks.push(response.chunks[0].clone());
        response.chunks[0].bytes.resize(MAX_RESPONSE_BYTES, 0);
        let mut transport = FakeTransport::default().serve(url, response);
        assert_eq!(
            fetch_indexer(url, &FetchConfig::default(), &dns, &mut transport),
            Err(FetchRejection::TooLarge)
        );
    }

    #[test]
    fn total_timeout_spans_all_redirect_hops() {
        let dns = FakeDns::with("indexer.example", &[IpAddr::V4(PUBLIC_V4)]);
        let u = |n: u8| format!("https://indexer.example/hop{n}");
        let mut transport = FakeTransport::default()
            .serve(&u(0), redirect(&u(1), 4_900))
            .serve(&u(1), redirect(&u(2), 4_900))
            .serve(&u(2), redirect(&u(3), 4_900))
            .serve(&u(3), ok(4_900, 10_000));
        assert_eq!(
            fetch_indexer(&u(0), &FetchConfig::default(), &dns, &mut transport),
            Err(FetchRejection::Timeout)
        );
    }

    #[test]
    fn path_absolute_redirect_from_ipv6_literal_host_is_rebracketed() {
        let start = format!("https://[{PUBLIC_V6}]/api");
        let location = "/next?q=https://example.invalid/";
        let next = format!("https://[{PUBLIC_V6}]{location}");
        let mut transport = FakeTransport::default()
            .serve(&start, redirect(location, 5))
            .serve(&next, ok(5, 5));
        assert_eq!(
            fetch_indexer(&start, &FetchConfig::default(), &NoDns, &mut transport),
            Ok(b"ok".to_vec())
        );
        assert_eq!(transport.dials[1].url, next);
    }
}
