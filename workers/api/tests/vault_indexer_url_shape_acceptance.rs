use nntune_api::vault::{DnsResolver, IndexerConfig, VaultError};
use std::net::IpAddr;

struct PublicDns;

impl DnsResolver for PublicDns {
    fn resolve(&self, _host: &str) -> Vec<IpAddr> {
        vec!["93.184.216.34".parse().expect("test fixture")]
    }
}

fn indexer(url: &str) -> IndexerConfig {
    IndexerConfig {
        url: url.into(),
        api_key: "idx-key".into(),
    }
}

#[test]
fn explicit_non_443_port_is_invalid() {
    for url in [
        "https://index.example.com:8443/api",
        "https://index.example.com:8080/api",
        "https://index.example.com:80/api",
        "https://index.example.com:0/api",
    ] {
        assert!(
            matches!(indexer(url).validate(&PublicDns), Err(VaultError::Invalid)),
            "explicit non-443 port must be Invalid: {url}"
        );
    }
}

#[test]
fn embedded_userinfo_is_invalid() {
    for url in [
        "https://user@index.example.com/api",
        "https://user:secret@index.example.com/api",
        "https://:secret@index.example.com/api",
        // Empty userinfo: parsed username/password are `""`/`None`, but
        // the raw authority still carries an `@`.
        "https://@index.example.com/api",
        "https://:@index.example.com/api",
        "https://index.example.com@evil.example.com/api",
        // Obfuscated empty userinfo: the parser strips ASCII tab/newline
        // and treats backslashes as slashes for HTTPS, so these still
        // parse with a raw `@` in the authority even though no literal
        // `://` precedes it.
        "https:/@index.example.com/api",
        "https:\n//@index.example.com/api",
        "https:\t//@index.example.com/api",
        "https:/\n/@index.example.com/api",
        "https:\\\\@index.example.com/api",
        "https:\\//@index.example.com/api",
        "https:\n//:secret@index.example.com/api",
        "https:\\\\:secret@index.example.com/api",
        // Extra-slash empty userinfo: the parser skips any number of
        // slashes after the HTTPS scheme, so these parse with the real
        // host while the raw authority (between `://` and the next
        // `/`) is empty and its `@` is never seen by an authority scan.
        "https:///@index.example.com/api",
        "https:///:@index.example.com/api",
        "https:////@index.example.com/api",
        "https:///index.example.com/api",
        "https:///:secret@index.example.com/api",
        "https:@index.example.com/api://x",
        "https:/@index.example.com/api://x",
        "https:@index.example.com/api?q=://x",
        "https::@index.example.com/api://x",
        "https:@index.example.com:443/api://x",
        "https::secret@index.example.com/api://x",
        "https:/:secret@index.example.com/api://x",
    ] {
        assert!(
            matches!(indexer(url).validate(&PublicDns), Err(VaultError::Invalid)),
            "embedded userinfo must be Invalid: {url}"
        );
    }

    let valid = Ok(("index.example.com", 443));
    let invalid = Err(&VaultError::Invalid);
    for (url, expected) in [
        ("https://index.example.com:443?q=@artist", valid),
        ("https://@index.example.com:443?q=@artist", invalid),
        ("https://index.example.com:4430?q=@artist", invalid),
        ("https://index.example.com:443?q=@artist#", invalid),
    ] {
        let result = indexer(url).validate(&PublicDns);
        assert_eq!(
            result.as_ref().map(|target| (target.host(), target.port())),
            expected,
            "{url}"
        );
    }
}

#[test]
fn default_port_and_clean_urls_still_validate() {
    for url in [
        "https://index.example.com/api",
        "https://index.example.com/",
        "https://index.example.com",
        "https://index.example.com/api/v2/search",
    ] {
        assert!(
            indexer(url).validate(&PublicDns).is_ok(),
            "clean default-port URL must validate: {url}"
        );
    }
}
