use std::cell::RefCell;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use nntune_ingest::indexer_fetch::{
    fetch_indexer, url_host_for_log, validate_indexer_url, BodyChunk, DnsResolver, FetchConfig,
    FetchRejection, IndexerTransport, PinnedRequest, RawResponse, ALLOWED_INDEXER_PORT,
};
use nntune_ingest::newznab::{build_search_url, inject_api_key, SearchParams};
use nntune_ssrf_guard::{forbidden_addrs, PUBLIC_CONTROL_VECTORS};

const HOST: &str = "indexer.example";
const OTHER_HOST: &str = "api.other.example";
const SEARCH_URL: &str =
    "https://indexer.example/api?t=music&o=json&q=dark%20side&limit=25&offset=0";
const METADATA_V4: Ipv4Addr = Ipv4Addr::new(169, 254, 169, 254);
const PUBLIC_V4: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);
const PUBLIC_V4_B: Ipv4Addr = Ipv4Addr::new(8, 8, 8, 8);
const PUBLIC_V6: Ipv6Addr = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);
const BODY: &[u8] = br#"{"channel":{"title":"indexer"},"items":[]}"#;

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

    fn lookups(&self) -> Vec<String> {
        self.lookups.borrow().clone()
    }
}

impl DnsResolver for FakeDns {
    fn resolve(&self, host: &str) -> Vec<IpAddr> {
        self.lookups.borrow_mut().push(host.to_string());
        self.map.get(host).cloned().unwrap_or_default()
    }
}

struct FlipDns {
    answers: Vec<Vec<IpAddr>>,
    calls: RefCell<usize>,
}

impl FlipDns {
    fn calls(&self) -> usize {
        *self.calls.borrow()
    }
}

impl DnsResolver for FlipDns {
    fn resolve(&self, _host: &str) -> Vec<IpAddr> {
        let mut calls = self.calls.borrow_mut();
        let answer = self.answers[(*calls).min(self.answers.len() - 1)].clone();
        *calls += 1;
        answer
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

    fn dialed_urls(&self) -> Vec<String> {
        self.dials.iter().map(|d| d.url.clone()).collect()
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

fn ok_response(body: &[u8]) -> RawResponse {
    RawResponse {
        status: 200,
        location: None,
        connect_delay_ms: 5,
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
        connect_delay_ms: 5,
        chunks: vec![],
    }
}

fn public_dns() -> FakeDns {
    FakeDns::with(HOST, &[IpAddr::V4(PUBLIC_V4)])
}

#[test]
fn forbidden_ip_literals_blocked_before_fetch() {
    let dns = FakeDns::default();
    let mut transport = FakeTransport::default();
    let mut urls: Vec<String> = [
        Ipv4Addr::new(169, 254, 169, 254),
        Ipv4Addr::new(127, 0, 0, 1),
        Ipv4Addr::new(10, 0, 0, 5),
        Ipv4Addr::new(172, 16, 0, 9),
        Ipv4Addr::new(192, 168, 1, 1),
        Ipv4Addr::new(169, 254, 1, 1),
        Ipv4Addr::new(100, 64, 0, 1),
        Ipv4Addr::new(0, 0, 0, 0),
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::new(198, 18, 0, 1),
        Ipv4Addr::new(240, 0, 0, 1),
    ]
    .iter()
    .map(|ip| format!("https://{ip}/api?t=music"))
    .collect();
    urls.extend(
        [
            "https://[::1]/api?t=music",
            "https://[fe80::1]/api?t=music",
            "https://[fd00::1]/api?t=music",
            "https://[fc00::1]/api?t=music",
            "https://[ff02::1]/api?t=music",
        ]
        .iter()
        .map(|u| u.to_string()),
    );
    for url in &urls {
        let err = fetch_indexer(url, &FetchConfig::default(), &dns, &mut transport)
            .expect_err("non-public literal must be blocked");
        assert_eq!(err, FetchRejection::ForbiddenAddress, "url {url}");
        assert_eq!(err.code(), "indexer_fetch_forbidden_address", "url {url}");
        assert!((400..500).contains(&err.http_status()), "url {url}");
    }
    assert!(transport.dials.is_empty(), "blocked before any dial");
    assert!(dns.lookups().is_empty(), "IP literals never hit DNS");
}

#[test]
fn host_resolving_to_forbidden_or_mixed_answers_blocked_before_fetch() {
    for addrs in [
        vec![IpAddr::V4(METADATA_V4)],
        vec![IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3))],
        vec![IpAddr::V4(PUBLIC_V4), IpAddr::V4(METADATA_V4)],
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST), IpAddr::V4(PUBLIC_V4)],
        vec![IpAddr::V6(PUBLIC_V6), IpAddr::V6(Ipv6Addr::LOCALHOST)],
        vec![IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1))],
        vec![
            IpAddr::V4(PUBLIC_V4),
            IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1)),
        ],
    ]
    .into_iter()
    .chain(forbidden_addrs().into_iter().map(|ip| vec![ip]))
    {
        let dns = FakeDns::with(HOST, &addrs);
        let mut transport = FakeTransport::default();
        let err = fetch_indexer(SEARCH_URL, &FetchConfig::default(), &dns, &mut transport)
            .expect_err("forbidden resolved address must be blocked");
        assert_eq!(err, FetchRejection::ForbiddenAddress, "addrs {addrs:?}");
        assert!((400..500).contains(&err.http_status()), "addrs {addrs:?}");
        assert!(transport.dials.is_empty(), "blocked before any dial");
    }

    let mut transport = FakeTransport::default();
    let err = fetch_indexer(
        SEARCH_URL,
        &FetchConfig::default(),
        &FakeDns::default(),
        &mut transport,
    )
    .expect_err("unresolvable host must be refused");
    assert_eq!(err, FetchRejection::UnresolvableHost);
    assert!((400..500).contains(&err.http_status()));
    assert!(transport.dials.is_empty());
}

#[test]
fn public_host_validates_with_all_vetted_addresses() {
    let expected = vec![
        IpAddr::V4(PUBLIC_V4),
        IpAddr::V4(PUBLIC_V4_B),
        IpAddr::V6(PUBLIC_V6),
    ];
    let dns = FakeDns::with(HOST, &expected);
    let target = validate_indexer_url(
        "https://Indexer.Example./api?t=music",
        &FetchConfig::default(),
        &dns,
    )
    .expect("public indexer host must validate");
    assert_eq!(target.host, HOST, "normalized hostname for SNI and Host");
    assert_eq!(target.port, ALLOWED_INDEXER_PORT);
    assert_eq!(target.addresses, expected, "no vetted address is dropped");
    assert_eq!(
        dns.lookups(),
        vec![HOST.to_string()],
        "exactly one resolve of the normalized name"
    );

    let target = validate_indexer_url(
        "https://indexer.example:443/api?t=music",
        &FetchConfig::default(),
        &dns,
    )
    .expect("explicit 443 must validate");
    assert_eq!(target.port, 443);
    assert_eq!(target.addresses, expected);

    let literal_dns = FakeDns::default();
    let public_literal_url = format!("https://{}/api?t=music", PUBLIC_CONTROL_VECTORS[0]);
    let target = validate_indexer_url(&public_literal_url, &FetchConfig::default(), &literal_dns)
        .expect("public literal must validate");
    assert_eq!(target.addresses, vec![IpAddr::V4(PUBLIC_V4)]);
    assert!(literal_dns.lookups().is_empty());
}

#[test]
fn port_allowlist_is_https_443_only() {
    let dns = public_dns();
    let mut transport = FakeTransport::default();
    let public_v4_url = format!("https://{}:8443/api?t=music", PUBLIC_CONTROL_VECTORS[0]);
    let public_v6_url = format!("https://[{}]:8443/api?t=music", PUBLIC_CONTROL_VECTORS[1]);
    let urls = [
        "https://indexer.example:8443/api?t=music".to_string(),
        "https://indexer.example:80/api?t=music".to_string(),
        "https://indexer.example:22/api?t=music".to_string(),
        "https://indexer.example:25/api?t=music".to_string(),
        "https://indexer.example:65535/api?t=music".to_string(),
        public_v4_url,
        public_v6_url,
    ];
    for url in &urls {
        let err = fetch_indexer(url, &FetchConfig::default(), &dns, &mut transport)
            .expect_err("non-443 port must be blocked");
        assert_eq!(err, FetchRejection::PortNotAllowed, "url {url}");
        assert_eq!(err.code(), "indexer_fetch_port_not_allowed", "url {url}");
        assert!((400..500).contains(&err.http_status()), "url {url}");
    }
    assert!(transport.dials.is_empty(), "blocked before any dial");
}

#[test]
fn bad_scheme_credentials_and_malformed_blocked_before_fetch() {
    let dns = public_dns();
    let mut transport = FakeTransport::default();
    for (url, want) in [
        (
            "http://indexer.example/api?t=music",
            FetchRejection::BadScheme,
        ),
        ("ftp://indexer.example/api", FetchRejection::BadScheme),
        ("file:///etc/passwd", FetchRejection::BadScheme),
        ("gopher://indexer.example/x", FetchRejection::BadScheme),
        (
            "https://user:pass@indexer.example/api?t=music",
            FetchRejection::EmbeddedCredentials,
        ),
        (
            "https://user@indexer.example/api?t=music",
            FetchRejection::EmbeddedCredentials,
        ),
        ("https://", FetchRejection::MalformedUrl),
        ("https:///api?t=music", FetchRejection::MalformedUrl),
        ("not a url", FetchRejection::MalformedUrl),
        ("", FetchRejection::MalformedUrl),
        (
            "https://indexer.example/api?t=music&q=a b",
            FetchRejection::MalformedUrl,
        ),
    ] {
        let err = fetch_indexer(url, &FetchConfig::default(), &dns, &mut transport)
            .expect_err("hostile URL must be blocked");
        assert_eq!(err, want, "url {url}");
        assert!((400..500).contains(&err.http_status()), "url {url}");
    }
    assert!(transport.dials.is_empty(), "every block is before any dial");
}

#[test]
fn fetch_dials_only_pinned_addresses_with_hostname_for_sni() {
    let vetted = vec![IpAddr::V4(PUBLIC_V4), IpAddr::V6(PUBLIC_V6)];
    let dns = FlipDns {
        answers: vec![vetted.clone(), vec![IpAddr::V4(METADATA_V4)]],
        calls: RefCell::new(0),
    };
    let mut transport = FakeTransport::default().serve(SEARCH_URL, ok_response(BODY));
    let cfg = FetchConfig {
        dial_timeout_ms: 250,
        ..FetchConfig::default()
    };
    let bytes =
        fetch_indexer(SEARCH_URL, &cfg, &dns, &mut transport).expect("public indexer must fetch");
    assert_eq!(bytes, BODY);
    assert_eq!(dns.calls(), 1, "one resolve per hop; the dial must pin it");
    assert_eq!(transport.dials.len(), 1);
    let dial = &transport.dials[0];
    assert_eq!(dial.addresses, vetted, "dial only the vetted addresses");
    assert_eq!(dial.host, HOST);
    assert_eq!(dial.sni_host, HOST, "hostname retained for TLS SNI");
    assert_eq!(dial.port, ALLOWED_INDEXER_PORT);
    assert_eq!(dial.dial_timeout_ms, 250);
    assert_eq!(dial.url, SEARCH_URL);

    let dns = FlipDns {
        answers: vec![vec![IpAddr::V4(METADATA_V4)], vetted],
        calls: RefCell::new(0),
    };
    let mut transport = FakeTransport::default();
    let err = fetch_indexer(SEARCH_URL, &FetchConfig::default(), &dns, &mut transport)
        .expect_err("private first answer must be blocked");
    assert_eq!(err, FetchRejection::ForbiddenAddress);
    assert_eq!(dns.calls(), 1);
    assert!(transport.dials.is_empty());
}

#[test]
fn redirect_loop_blocked_at_cap_with_stable_4xx() {
    let dns = public_dns();
    let cfg = FetchConfig {
        max_redirects: 2,
        ..FetchConfig::default()
    };
    let mut transport = FakeTransport::default().serve(SEARCH_URL, redirect_response(SEARCH_URL));
    let err = fetch_indexer(SEARCH_URL, &cfg, &dns, &mut transport)
        .expect_err("redirect loop must be blocked");
    assert_eq!(err, FetchRejection::TooManyRedirects);
    assert_eq!(err.code(), "indexer_fetch_too_many_redirects");
    assert!((400..500).contains(&err.http_status()));
    assert_eq!(transport.dials.len(), 3, "initial + 2 hops, then cut off");
    assert_eq!(dns.lookups().len(), 3);
    assert!(transport
        .dials
        .iter()
        .all(|d| d.addresses == vec![IpAddr::V4(PUBLIC_V4)] && d.port == 443));
}

#[test]
fn redirect_hops_are_reguarded() {
    let mut dns = public_dns();
    dns.map
        .insert(OTHER_HOST.to_string(), vec![IpAddr::V4(METADATA_V4)]);

    for (location, want) in [
        (
            "https://api.other.example/api?t=music",
            FetchRejection::ForbiddenAddress,
        ),
        (
            "http://indexer.example/api?t=music",
            FetchRejection::BadScheme,
        ),
        (
            "https://indexer.example:8443/api?t=music",
            FetchRejection::PortNotAllowed,
        ),
        (
            "//api.other.example/api?t=music",
            FetchRejection::ForbiddenAddress,
        ),
    ] {
        let mut transport = FakeTransport::default().serve(SEARCH_URL, redirect_response(location));
        let err = fetch_indexer(SEARCH_URL, &FetchConfig::default(), &dns, &mut transport)
            .expect_err("hostile redirect hop must be blocked");
        assert_eq!(err, want, "location {location}");
        assert!(
            (400..500).contains(&err.http_status()),
            "location {location}"
        );
        assert_eq!(
            transport.dialed_urls(),
            vec![SEARCH_URL.to_string()],
            "blocked hop is never dialed: {location}"
        );
    }

    let no_location = RawResponse {
        status: 302,
        location: None,
        connect_delay_ms: 5,
        chunks: vec![],
    };
    let mut transport = FakeTransport::default().serve(SEARCH_URL, no_location);
    let err = fetch_indexer(SEARCH_URL, &FetchConfig::default(), &dns, &mut transport)
        .expect_err("redirect without a Location is not a success");
    assert_eq!(err, FetchRejection::UpstreamStatus(302));
}

#[test]
fn built_search_url_fetches_and_redirects_stay_guarded() {
    let bare = build_search_url(&SearchParams {
        base_url: "https://indexer.example",
        query: "dark side",
        categories: &[],
        limit: 25,
        offset: 0,
    })
    .expect("fixture search URL must build");
    let with_key = inject_api_key(&bare, "synthetic-test-key").expect("key must inject");
    assert!(with_key.contains("apikey=synthetic-test-key"));

    let mut dns = public_dns();
    dns.map
        .insert(OTHER_HOST.to_string(), vec![IpAddr::V4(PUBLIC_V4_B)]);

    let mut transport = FakeTransport::default().serve(&with_key, ok_response(BODY));
    let bytes = fetch_indexer(&with_key, &FetchConfig::default(), &dns, &mut transport)
        .expect("built search URL must fetch");
    assert_eq!(bytes, BODY);
    assert_eq!(transport.dialed_urls(), vec![with_key.clone()]);
    assert_eq!(transport.dials[0].sni_host, HOST);

    let final_url = "https://indexer.example/api?t=music&o=json&final=1";
    let mut transport = FakeTransport::default()
        .serve(SEARCH_URL, redirect_response("/api?t=music&o=json&final=1"))
        .serve(final_url, ok_response(BODY));
    let bytes = fetch_indexer(SEARCH_URL, &FetchConfig::default(), &dns, &mut transport)
        .expect("same-host redirect must be followed");
    assert_eq!(bytes, BODY);
    assert_eq!(
        transport.dialed_urls(),
        vec![SEARCH_URL.to_string(), final_url.to_string()]
    );

    let cross_url = "https://api.other.example/api?t=music&o=json";
    let mut transport = FakeTransport::default()
        .serve(&with_key, redirect_response(cross_url))
        .serve(cross_url, ok_response(BODY));
    let bytes = fetch_indexer(&with_key, &FetchConfig::default(), &dns, &mut transport)
        .expect("public cross-host hop must be followed");
    assert_eq!(bytes, BODY);
    assert_eq!(transport.dials.len(), 2);
    let second = &transport.dials[1];
    assert_eq!(second.host, OTHER_HOST);
    assert_eq!(second.sni_host, OTHER_HOST);
    assert_eq!(second.addresses, vec![IpAddr::V4(PUBLIC_V4_B)]);
    assert!(
        !second.url.contains("synthetic-test-key"),
        "api key must not be forwarded across hosts: {}",
        second.url
    );
}

#[test]
fn dial_and_total_timeouts_have_stable_codes() {
    let dns = public_dns();
    let cfg = FetchConfig {
        dial_timeout_ms: 100,
        timeout_ms: 1_000,
        ..FetchConfig::default()
    };

    let slow_dial = RawResponse {
        connect_delay_ms: 100,
        ..ok_response(BODY)
    };
    let mut transport = FakeTransport::default().serve(SEARCH_URL, slow_dial);
    let err = fetch_indexer(SEARCH_URL, &cfg, &dns, &mut transport)
        .expect_err("a dial reaching the deadline must abort");
    assert_eq!(err, FetchRejection::DialTimeout);
    assert_eq!(err.code(), "indexer_fetch_dial_timeout");
    assert_eq!(err.http_status(), 504);

    let drip = RawResponse {
        status: 200,
        location: None,
        connect_delay_ms: 50,
        chunks: vec![
            BodyChunk {
                delay_ms: 400,
                bytes: BODY[..10].to_vec(),
            },
            BodyChunk {
                delay_ms: 600,
                bytes: BODY[10..].to_vec(),
            },
        ],
    };
    let mut transport = FakeTransport::default().serve(SEARCH_URL, drip);
    let err = fetch_indexer(SEARCH_URL, &cfg, &dns, &mut transport)
        .expect_err("slow-drip fetch must time out, not hang or succeed");
    assert_eq!(err, FetchRejection::Timeout);
    assert_eq!(err.code(), "indexer_fetch_timeout");
    assert_eq!(err.http_status(), 504);

    let in_budget = RawResponse {
        status: 200,
        location: None,
        connect_delay_ms: 99,
        chunks: vec![BodyChunk {
            delay_ms: 900,
            bytes: BODY.to_vec(),
        }],
    };
    let mut transport = FakeTransport::default().serve(SEARCH_URL, in_budget);
    let bytes = fetch_indexer(SEARCH_URL, &cfg, &dns, &mut transport)
        .expect("in-budget fetch must succeed");
    assert_eq!(bytes, BODY);
}

#[test]
fn decision_log_host_never_leaks_url_secrets() {
    let host =
        url_host_for_log("https://user:SECRET-PASS@indexer.example/api?t=music&apikey=SECRET-KEY");
    assert_eq!(host, HOST);
    assert!(!host.contains("SECRET"));

    assert_eq!(url_host_for_log(SEARCH_URL), HOST);
    assert_eq!(
        url_host_for_log("https://indexer.example:8443/api?apikey=SECRET-KEY"),
        HOST
    );
    let metadata = Ipv4Addr::new(169, 254, 169, 254);
    assert_eq!(
        url_host_for_log(&format!("https://{metadata}/latest/meta-data/")),
        metadata.to_string()
    );
    assert_eq!(url_host_for_log("https://[fd00::1]/api"), "fd00::1");
    for garbage in ["", "not a url", "https://", "://missing-scheme"] {
        let host = url_host_for_log(garbage);
        assert!(
            !host.contains("SECRET") && (garbage.is_empty() || !host.contains(garbage)),
            "unparseable input must not echo back: {host:?}"
        );
    }
}
