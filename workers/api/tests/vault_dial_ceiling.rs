use nntune_api::vault::{DnsResolver, ProviderConfig, VaultError};
use std::net::IpAddr;

struct ListDns(Vec<IpAddr>);

impl DnsResolver for ListDns {
    fn resolve(&self, _host: &str) -> Vec<IpAddr> {
        self.0.clone()
    }
}

fn public_six() -> Vec<IpAddr> {
    [
        "8.8.8.8",
        "1.1.1.1",
        "9.9.9.9",
        "4.2.2.1",
        "208.67.222.222",
        "93.184.216.34",
    ]
    .iter()
    .map(|s| s.parse().expect("test fixture"))
    .collect()
}

fn provider_with_max(max_connections: u32) -> ProviderConfig {
    ProviderConfig {
        host: "news.example.com".into(),
        port: 119,
        tls: true,
        username: "u".into(),
        password: "p".into(),
        max_connections,
        allow_insecure_plaintext: false,
    }
}

#[test]
fn six_public_addresses_succeed_with_first_four_in_order() {
    let answers = public_six();
    let target = provider_with_max(4)
        .validate(&ListDns(answers.clone()))
        .expect("6 public answers must validate");
    assert_eq!(target.addresses(), &answers[..4]);
    assert_eq!(target.host(), "news.example.com");
    assert_eq!(target.port(), 119);
}

#[test]
fn forbidden_at_any_position_including_fifth_rejects_whole_target() {
    let forbidden: IpAddr = "192.0.2.1".parse().unwrap();
    for pos in 0..6 {
        let mut answers = public_six();
        answers[pos] = forbidden;
        assert!(
            matches!(
                provider_with_max(4).validate(&ListDns(answers)),
                Err(VaultError::Invalid)
            ),
            "forbidden IP at position {pos} must reject the whole target"
        );
    }
}
