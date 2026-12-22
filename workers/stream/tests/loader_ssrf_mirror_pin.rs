use nntune_stream::loader::{
    map_loader_error, vet_dial_plan, DialPlan, LoaderDenial, VetDialPlanRequest,
};
use std::net::Ipv4Addr;

fn v4(a: u8, b: u8, c: u8, d: u8) -> String {
    Ipv4Addr::new(a, b, c, d).to_string()
}

fn refs(list: &[String]) -> Vec<&str> {
    list.iter().map(String::as_str).collect()
}

fn request<'a>(host: &'a str, candidates: &'a [&'a str]) -> VetDialPlanRequest<'a> {
    VetDialPlanRequest {
        host,
        port: 563,
        tls: true,
        allow_insecure_plaintext: false,
        candidates,
    }
}

fn deny(candidate: &str) {
    let own = [candidate.to_string()];
    let listed = refs(&own);
    let req = request("news.example.invalid", &listed);
    match vet_dial_plan(&req) {
        Ok(_) => panic!("forbidden mirror vector admitted: {candidate}"),
        Err(denial) => assert_eq!(denial, LoaderDenial::ProviderUnavailable),
    }
}

fn admit(candidate: &str) -> DialPlan {
    let own = [candidate.to_string()];
    let listed = refs(&own);
    let req = request("news.example.invalid", &listed);
    match vet_dial_plan(&req) {
        Ok(plan) => plan,
        Err(denial) => panic!("public boundary vector denied: {candidate}: {denial}"),
    }
}

#[test]
fn mirror_pins_transition_and_special_use_v6_families() {
    for candidate in [
        "2002:a00:1::1",
        "2002:7f00:1::1",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "2001::1",
        "3fff::1",
        "::ffff:127.0.0.1",
        "64:ff9b::7f00:1",
        "64:ff9b::5db8:d822",
    ] {
        deny(candidate);
    }
    deny(&format!("::ffff:{}", v4(10, 0, 0, 5)));
}

#[test]
fn mirror_pins_carrier_grade_nat_mask_edges() {
    deny(&v4(100, 127, 255, 255));
    for octets in [
        [100, 63, 255, 255],
        [100, 128, 0, 1],
        [198, 17, 255, 255],
        [198, 20, 0, 1],
        [223, 255, 255, 255],
    ] {
        admit(&v4(octets[0], octets[1], octets[2], octets[3]));
    }
}

#[test]
fn literal_host_requires_every_answer_to_match() {
    let host = v4(93, 184, 216, 34);
    let other = v4(93, 184, 216, 35);
    let plan = vet_dial_plan(&request(&host, &[&host, &host])).expect("exact literal accepted");
    assert_eq!(plan.peer().ip().to_string(), host);
    for candidates in [&[other.as_str()][..], &[host.as_str(), other.as_str()][..]] {
        assert_eq!(
            vet_dial_plan(&request(&host, candidates)).err(),
            Some(LoaderDenial::ProviderUnavailable)
        );
    }
}

#[test]
fn control_bytes_in_host_deny_with_a_public_candidate() {
    let candidate = v4(93, 184, 216, 34);
    for host in ["news\0.example.invalid", "news\x7f.example.invalid"] {
        assert_eq!(
            vet_dial_plan(&request(host, &[&candidate])).err(),
            Some(LoaderDenial::ProviderUnavailable)
        );
    }
}

const FRESH: &str = "123e4567-e89b-42d3-a456-426614174999";

fn exact(id: &str, code: &str) -> String {
    format!("{{\"v\":3,\"request_id\":\"{id}\",\"error\":\"{code}\"}}")
}

#[test]
fn invalid_uuid_variants_substitute_the_fresh_id() {
    for invalid in [
        "123e4567-e89b-42d3-0456-426614174000",
        "123e4567-e89b-42d3-f456-426614174000",
    ] {
        let mapped = map_loader_error(LoaderDenial::ProviderUnavailable, invalid, FRESH, true);
        assert_eq!(mapped.status(), 503);
        assert_eq!(mapped.body(), exact(FRESH, "provider_unavailable"));
    }
    let mapped = map_loader_error(
        LoaderDenial::ProviderUnavailable,
        "123e4567-e89b-42d3-b456-426614174000",
        FRESH,
        true,
    );
    assert_eq!(
        mapped.body(),
        exact(
            "123e4567-e89b-42d3-b456-426614174000",
            "provider_unavailable"
        )
    );
}
