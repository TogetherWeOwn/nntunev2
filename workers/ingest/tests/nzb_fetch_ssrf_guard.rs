use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use nntune_ingest::fixtures::SMALL_NZB;
use nntune_ingest::nzb_fetch::{
    fetch_nzb, url_host_for_log, validate_fetch_url, BodyChunk, DnsResolver, FetchConfig,
    FetchRejection, FetchTransport, RawResponse, FETCH_TIMEOUT_MS, MAX_REDIRECTS,
};
use nntune_ingest::nzb_intake::{estimate_nzb, MAX_NZB_BYTES};
use nntune_ssrf_guard::{FORBIDDEN_VECTORS, PUBLIC_CONTROL_VECTORS};

const ALLOWED_HOST: &str = "nzb.example";
const CDN_HOST: &str = "cdn.example";
const ALLOWED_URL: &str = "https://nzb.example/get/abc123.nzb";
const METADATA_V4: Ipv4Addr = Ipv4Addr::new(169, 254, 169, 254);
const PUBLIC_V4: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);

#[derive(Default)]
struct FakeDns {
    map: HashMap<String, Vec<IpAddr>>,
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
        self.map.get(host).cloned().unwrap_or_default()
    }
}

#[derive(Default)]
struct FakeTransport {
    routes: HashMap<String, RawResponse>,
    calls: Vec<String>,
}

impl FakeTransport {
    fn serve(mut self, url: &str, response: RawResponse) -> Self {
        self.routes.insert(url.to_string(), response);
        self
    }
}

impl FetchTransport for FakeTransport {
    fn get(&mut self, url: &str) -> Result<RawResponse, FetchRejection> {
        self.calls.push(url.to_string());
        self.routes
            .get(url)
            .cloned()
            .ok_or(FetchRejection::UpstreamStatus(404))
    }
}

fn config(allowed: &[&str]) -> FetchConfig {
    FetchConfig {
        allowed_hosts: allowed.iter().map(|h| h.to_string()).collect(),
        ..FetchConfig::default()
    }
}

fn ok_response(body: &[u8]) -> RawResponse {
    RawResponse {
        status: 200,
        location: None,
        chunks: vec![BodyChunk {
            delay_ms: 5,
            bytes: body.to_vec(),
        }],
    }
}

fn redirect_response(location: &str) -> RawResponse {
    RawResponse {
        status: 302,
        location: Some(location.to_string()),
        chunks: vec![],
    }
}

#[test]
fn contract_numbers_and_stable_codes_are_pinned() {
    assert_eq!(FETCH_TIMEOUT_MS, 10_000);
    assert_eq!(MAX_REDIRECTS, 3);
    let defaults = FetchConfig::default();
    assert!(defaults.allowed_hosts.is_empty(), "default must deny all");
    assert_eq!(defaults.timeout_ms, FETCH_TIMEOUT_MS);
    assert_eq!(defaults.max_redirects, MAX_REDIRECTS);
    assert_eq!(defaults.max_bytes, MAX_NZB_BYTES);

    let cases = [
        (FetchRejection::BadScheme, "nzb_fetch_bad_scheme", 400),
        (FetchRejection::MalformedUrl, "nzb_fetch_malformed_url", 400),
        (
            FetchRejection::EmbeddedCredentials,
            "nzb_fetch_embedded_credentials",
            400,
        ),
        (
            FetchRejection::HostNotAllowlisted,
            "nzb_fetch_host_not_allowlisted",
            403,
        ),
        (
            FetchRejection::ForbiddenAddress,
            "nzb_fetch_forbidden_address",
            403,
        ),
        (
            FetchRejection::UnresolvableHost,
            "nzb_fetch_unresolvable_host",
            400,
        ),
        (
            FetchRejection::TooManyRedirects,
            "nzb_fetch_too_many_redirects",
            400,
        ),
        (FetchRejection::Timeout, "nzb_fetch_timeout", 504),
        (FetchRejection::TooLarge, "nzb_fetch_too_large", 413),
        (
            FetchRejection::UpstreamStatus(503),
            "nzb_fetch_upstream_status",
            502,
        ),
    ];
    for (rejection, code, status) in cases {
        assert_eq!(rejection.code(), code, "stable code for {rejection:?}");
        assert_eq!(
            rejection.http_status(),
            status,
            "stable status for {rejection:?}"
        );
    }
}

#[test]
fn metadata_ip_literal_blocked_even_when_allowlisted() {
    let dns = FakeDns::default();
    let mut transport = FakeTransport::default();
    let metadata_url = "https://169.254.169.254/latest/meta-data/";
    let err = fetch_nzb(
        metadata_url,
        &config(&["169.254.169.254"]),
        &dns,
        &mut transport,
    )
    .expect_err("metadata IP must be blocked");
    assert_eq!(err, FetchRejection::ForbiddenAddress);
    assert_eq!(err.code(), "nzb_fetch_forbidden_address");
    assert!((400..500).contains(&err.http_status()));
    assert!(transport.calls.is_empty(), "blocked before any fetch");

    for url in [
        "https://127.0.0.1/x.nzb",
        "https://10.0.0.5/x.nzb",
        "https://192.168.1.1/x.nzb",
        "https://172.16.0.9/x.nzb",
        "https://100.64.0.1/x.nzb",
        "https://[::1]/x.nzb",
        "https://[fe80::1]/x.nzb",
        "https://[fd00::1]/x.nzb",
    ] {
        let host = url_host_for_log(url);
        let err = validate_fetch_url(url, &config(&[host.as_str()]), &dns)
            .expect_err("non-public literal must be blocked");
        assert_eq!(err, FetchRejection::ForbiddenAddress, "url {url}");
    }
}

#[test]
fn shared_transition_vectors_blocked_even_when_allowlisted() {
    for raw in FORBIDDEN_VECTORS {
        let url = format!("https://[{raw}]/x.nzb");
        let host = url_host_for_log(&url);
        assert_eq!(host, raw.to_ascii_lowercase(), "log host for {raw}");
        let dns = FakeDns::default();
        let err = validate_fetch_url(&url, &config(&[host.as_str()]), &dns)
            .expect_err("shared forbidden literal must be blocked");
        assert_eq!(err, FetchRejection::ForbiddenAddress, "vector {raw}");
        assert_eq!(err.code(), "nzb_fetch_forbidden_address");
        let mut transport = FakeTransport::default();
        let err = fetch_nzb(&url, &config(&[host.as_str()]), &dns, &mut transport)
            .expect_err("shared forbidden literal must be blocked before fetch");
        assert_eq!(err, FetchRejection::ForbiddenAddress, "vector {raw}");
        assert!(
            transport.calls.is_empty(),
            "blocked before any fetch: {raw}"
        );

        let ip: IpAddr = raw.parse().expect("shared vector must parse");
        let dns = FakeDns::with(ALLOWED_HOST, &[ip]);
        let mut transport = FakeTransport::default();
        let err = fetch_nzb(ALLOWED_URL, &config(&[ALLOWED_HOST]), &dns, &mut transport)
            .expect_err("shared forbidden DNS answer must be blocked");
        assert_eq!(err, FetchRejection::ForbiddenAddress, "vector {raw}");
        assert!(
            transport.calls.is_empty(),
            "blocked before any fetch: {raw}"
        );
    }
}

#[test]
fn shared_public_controls_are_not_blocked() {
    for raw in PUBLIC_CONTROL_VECTORS {
        let ip: IpAddr = raw.parse().expect("public control must parse");
        let url = if raw.contains(':') {
            format!("https://[{raw}]/x.nzb")
        } else {
            format!("https://{raw}/x.nzb")
        };
        let host = url_host_for_log(&url);
        let validated = validate_fetch_url(&url, &config(&[host.as_str()]), &FakeDns::default())
            .expect("public control literal must validate");
        assert_eq!(validated.addresses, vec![ip], "control {raw}");

        let dns = FakeDns::with(ALLOWED_HOST, &[ip]);
        let mut transport =
            FakeTransport::default().serve(ALLOWED_URL, ok_response(SMALL_NZB.as_bytes()));
        let bytes = fetch_nzb(ALLOWED_URL, &config(&[ALLOWED_HOST]), &dns, &mut transport)
            .expect("public control DNS answer must fetch");
        assert_eq!(bytes, SMALL_NZB.as_bytes(), "control {raw}");
    }
}

#[test]
fn allowlisted_host_resolving_to_forbidden_address_blocked_before_fetch() {
    for addrs in [
        vec![IpAddr::V4(METADATA_V4)],
        vec![IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3))],
        vec![IpAddr::V4(PUBLIC_V4), IpAddr::V4(METADATA_V4)],
        vec![IpAddr::V6(Ipv6Addr::LOCALHOST)],
    ] {
        let dns = FakeDns::with(ALLOWED_HOST, &addrs);
        let mut transport = FakeTransport::default();
        let err = fetch_nzb(ALLOWED_URL, &config(&[ALLOWED_HOST]), &dns, &mut transport)
            .expect_err("forbidden resolved address must be blocked");
        assert_eq!(err, FetchRejection::ForbiddenAddress, "addrs {addrs:?}");
        assert!((400..500).contains(&err.http_status()));
        assert!(transport.calls.is_empty(), "blocked before any fetch");
    }

    let mut transport = FakeTransport::default();
    let err = fetch_nzb(
        ALLOWED_URL,
        &config(&[ALLOWED_HOST]),
        &FakeDns::default(),
        &mut transport,
    )
    .expect_err("unresolvable host must be refused");
    assert_eq!(err, FetchRejection::UnresolvableHost);
    assert!(transport.calls.is_empty());
}

#[test]
fn bad_scheme_credentials_and_non_allowlisted_blocked_before_fetch() {
    let dns = FakeDns::with(ALLOWED_HOST, &[IpAddr::V4(PUBLIC_V4)]);
    let mut transport = FakeTransport::default();
    let cfg = config(&[ALLOWED_HOST]);

    for (url, want) in [
        ("http://nzb.example/x.nzb", FetchRejection::BadScheme),
        ("ftp://nzb.example/x.nzb", FetchRejection::BadScheme),
        ("file:///etc/passwd", FetchRejection::BadScheme),
        ("gopher://nzb.example/x", FetchRejection::BadScheme),
        (
            "https://user:pass@nzb.example/x.nzb",
            FetchRejection::EmbeddedCredentials,
        ),
        ("https://", FetchRejection::MalformedUrl),
        ("not a url", FetchRejection::MalformedUrl),
        (
            "https://evil.example/x.nzb",
            FetchRejection::HostNotAllowlisted,
        ),
        (
            "https://sub.nzb.example/x.nzb",
            FetchRejection::HostNotAllowlisted,
        ),
        (
            "https://nzb.example.evil.example/x.nzb",
            FetchRejection::HostNotAllowlisted,
        ),
    ] {
        let err =
            fetch_nzb(url, &cfg, &dns, &mut transport).expect_err("hostile URL must be blocked");
        assert_eq!(err, want, "url {url}");
        assert!((400..500).contains(&err.http_status()), "url {url}");
    }
    assert!(
        transport.calls.is_empty(),
        "every block happens before any fetch"
    );

    let err = fetch_nzb(ALLOWED_URL, &FetchConfig::default(), &dns, &mut transport)
        .expect_err("empty allowlist must deny");
    assert_eq!(err, FetchRejection::HostNotAllowlisted);
    assert!(transport.calls.is_empty());
}

#[test]
fn redirect_loop_blocked_at_cap_with_stable_4xx() {
    let dns = FakeDns::with(ALLOWED_HOST, &[IpAddr::V4(PUBLIC_V4)]);
    let mut cfg = config(&[ALLOWED_HOST]);
    cfg.max_redirects = 2;
    let mut transport = FakeTransport::default().serve(ALLOWED_URL, redirect_response(ALLOWED_URL));

    let err = fetch_nzb(ALLOWED_URL, &cfg, &dns, &mut transport)
        .expect_err("redirect loop must be blocked");
    assert_eq!(err, FetchRejection::TooManyRedirects);
    assert_eq!(err.code(), "nzb_fetch_too_many_redirects");
    assert!((400..500).contains(&err.http_status()));
    assert_eq!(transport.calls.len(), 3);
    cfg.max_redirects = u32::MAX;
    transport.calls.clear();
    assert_eq!(fetch_nzb(ALLOWED_URL, &cfg, &dns, &mut transport), Err(err));
    assert_eq!(transport.calls.len(), MAX_REDIRECTS as usize + 1);
}

#[test]
fn redirect_hops_are_reguarded() {
    let mut dns = FakeDns::with(ALLOWED_HOST, &[IpAddr::V4(PUBLIC_V4)]);
    dns.map
        .insert(CDN_HOST.to_string(), vec![IpAddr::V4(METADATA_V4)]);
    let cdn_url = "https://cdn.example/x.nzb";
    let mut transport = FakeTransport::default().serve(ALLOWED_URL, redirect_response(cdn_url));
    let err = fetch_nzb(
        ALLOWED_URL,
        &config(&[ALLOWED_HOST, CDN_HOST]),
        &dns,
        &mut transport,
    )
    .expect_err("redirect to a forbidden address must be blocked");
    assert_eq!(err, FetchRejection::ForbiddenAddress);
    assert_eq!(transport.calls, vec![ALLOWED_URL.to_string()]);

    let mut transport =
        FakeTransport::default().serve(ALLOWED_URL, redirect_response("http://nzb.example/x.nzb"));
    let err = fetch_nzb(ALLOWED_URL, &config(&[ALLOWED_HOST]), &dns, &mut transport)
        .expect_err("http downgrade must be blocked");
    assert_eq!(err, FetchRejection::BadScheme);
    assert_eq!(transport.calls, vec![ALLOWED_URL.to_string()]);

    let mut transport = FakeTransport::default()
        .serve(ALLOWED_URL, redirect_response("https://evil.example/x.nzb"));
    let err = fetch_nzb(ALLOWED_URL, &config(&[ALLOWED_HOST]), &dns, &mut transport)
        .expect_err("redirect off the allowlist must be blocked");
    assert_eq!(err, FetchRejection::HostNotAllowlisted);
    assert_eq!(transport.calls, vec![ALLOWED_URL.to_string()]);
}

#[test]
fn allowlisted_fixture_fetches_and_passes_intake() {
    let dns = FakeDns::with(ALLOWED_HOST, &[IpAddr::V4(PUBLIC_V4)]);
    let mut transport =
        FakeTransport::default().serve(ALLOWED_URL, ok_response(SMALL_NZB.as_bytes()));
    let bytes = fetch_nzb(ALLOWED_URL, &config(&[ALLOWED_HOST]), &dns, &mut transport)
        .expect("allowlisted fixture must fetch");
    assert_eq!(bytes, SMALL_NZB.as_bytes());
    let est = estimate_nzb(std::str::from_utf8(&bytes).unwrap())
        .expect("fetched fixture must pass intake");
    assert_eq!(est.file_count, 1);
    assert_eq!(transport.calls, vec![ALLOWED_URL.to_string()]);

    let validated = validate_fetch_url("https://NZB.Example/x.nzb", &config(&[ALLOWED_HOST]), &dns)
        .expect("case-insensitive host match");
    assert_eq!(validated.addresses, vec![IpAddr::V4(PUBLIC_V4)]);

    let final_url = "https://nzb.example/final.nzb";
    let mut transport = FakeTransport::default()
        .serve(ALLOWED_URL, redirect_response(final_url))
        .serve(final_url, ok_response(SMALL_NZB.as_bytes()));
    let bytes = fetch_nzb(ALLOWED_URL, &config(&[ALLOWED_HOST]), &dns, &mut transport)
        .expect("one allowlisted redirect must be followed");
    assert_eq!(bytes, SMALL_NZB.as_bytes());
    assert_eq!(
        transport.calls,
        vec![ALLOWED_URL.to_string(), final_url.to_string()]
    );
}

#[test]
fn upstream_status_and_oversize_map_to_stable_codes() {
    let dns = FakeDns::with(ALLOWED_HOST, &[IpAddr::V4(PUBLIC_V4)]);
    let mut transport = FakeTransport::default().serve(
        ALLOWED_URL,
        RawResponse {
            status: 500,
            location: None,
            chunks: vec![],
        },
    );
    let err = fetch_nzb(ALLOWED_URL, &config(&[ALLOWED_HOST]), &dns, &mut transport)
        .expect_err("upstream 500 must not be a successful fetch");
    assert_eq!(err, FetchRejection::UpstreamStatus(500));
    assert_eq!(err.code(), "nzb_fetch_upstream_status");

    let mut cfg = config(&[ALLOWED_HOST]);
    cfg.max_bytes = 16;
    let mut transport =
        FakeTransport::default().serve(ALLOWED_URL, ok_response(SMALL_NZB.as_bytes()));
    let err = fetch_nzb(ALLOWED_URL, &cfg, &dns, &mut transport)
        .expect_err("oversize body must be refused");
    assert_eq!(err, FetchRejection::TooLarge);
    assert_eq!(err.http_status(), 413);
}

#[test]
fn decision_log_host_never_leaks_url_secrets() {
    let host =
        url_host_for_log("https://user:SECRET-PASS@nzb.example/get/abc.nzb?apikey=SECRET-KEY");
    assert_eq!(host, ALLOWED_HOST);
    assert!(!host.contains("SECRET"));

    assert_eq!(url_host_for_log(ALLOWED_URL), ALLOWED_HOST);
    assert_eq!(
        url_host_for_log("https://169.254.169.254/x"),
        "169.254.169.254"
    );
    for garbage in ["", "not a url", "https://", "://missing-scheme"] {
        let host = url_host_for_log(garbage);
        assert!(
            !host.contains("SECRET") && (garbage.is_empty() || !host.contains(garbage)),
            "unparseable input must not echo back: {host:?}"
        );
    }
}

#[test]
fn simulator_is_never_wired_into_a_live_entry_point() {
    for source in [
        include_str!("../src/lib.rs"),
        include_str!("../src/queue_consumer.rs"),
    ] {
        assert!(!source.contains("nzb_fetch::"));
    }
}
