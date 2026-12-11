use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};

use nntune_ingest::nzb_fetch::{
    fetch_nzb, BodyChunk, DnsResolver, FetchConfig, FetchRejection, FetchTransport, RawResponse,
};

const ALLOWED_HOST: &str = "nzb.example";
const ALLOWED_URL: &str = "https://nzb.example/get/abc123.nzb";
const PUBLIC_V4: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);

#[derive(Default)]
struct FakeDns {
    map: HashMap<String, Vec<IpAddr>>,
}

impl FakeDns {
    fn public(host: &str) -> Self {
        let mut dns = Self::default();
        dns.map
            .insert(host.to_string(), vec![IpAddr::V4(PUBLIC_V4)]);
        dns
    }
}

impl DnsResolver for FakeDns {
    fn resolve(&self, host: &str) -> Vec<IpAddr> {
        self.map.get(host).cloned().unwrap_or_default()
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

fn config_with_timeout(timeout_ms: u64) -> FetchConfig {
    FetchConfig {
        allowed_hosts: vec![ALLOWED_HOST.to_string()],
        timeout_ms,
        ..FetchConfig::default()
    }
}

fn chunk(delay_ms: u64, bytes: &[u8]) -> BodyChunk {
    BodyChunk {
        delay_ms,
        bytes: bytes.to_vec(),
    }
}

fn ok_response(chunks: Vec<BodyChunk>) -> RawResponse {
    RawResponse {
        status: 200,
        location: None,
        chunks,
    }
}

#[test]
fn saturating_accumulation_at_u64_boundary_times_out() {
    let dns = FakeDns::public(ALLOWED_HOST);
    let cfg = config_with_timeout(u64::MAX);
    let mut transport = ScriptedTransport {
        responses: vec![ok_response(vec![
            chunk(u64::MAX - 100, b"<?xml"),
            chunk(200, b" version?>"),
        ])],
    };
    let err = fetch_nzb(ALLOWED_URL, &cfg, &dns, &mut transport)
        .expect_err("saturating sum past u64::MAX must time out");
    assert_eq!(err, FetchRejection::Timeout);
}
