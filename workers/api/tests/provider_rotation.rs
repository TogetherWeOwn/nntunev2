use nntune_api::vault;
use std::net::IpAddr;

struct FakeDns;
impl vault::DnsResolver for FakeDns {
    fn resolve(&self, host: &str) -> Vec<IpAddr> {
        match host {
            "news.example.com" | "other.example.com" => {
                vec!["93.184.216.34".parse().expect("test fixture")]
            }
            _ => vec![],
        }
    }
}

fn test_kek() -> [u8; 32] {
    [0x11u8; 32]
}

fn provider_with_password(password: &str) -> vault::ProviderConfig {
    vault::ProviderConfig {
        host: "news.example.com".into(),
        port: 563,
        tls: true,
        username: "alice".into(),
        password: password.into(),
        max_connections: 4,
        allow_insecure_plaintext: false,
    }
}

fn full_row_plaintext(password: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "provider": {
            "host": "news.example.com",
            "port": 563,
            "tls": true,
            "username": "alice",
            "password": password,
            "max_connections": 4,
        },
        "indexer": {
            "url": "https://indexer.example.com/api",
            "api_key": "indexer-s3cret-key",
        },
    }))
    .expect("test fixture")
}

fn seal(plaintext: &[u8]) -> vault::VaultBlob {
    vault::encrypt_vault(&test_kek(), 1, "user-1", plaintext).expect("encrypt old")
}

#[test]
fn rotation_swaps_credential_and_preserves_full_row() {
    let kek = test_kek();
    let user_id = "user-1";
    let now = 1_700_000_000u64;

    let old_blob = seal(&full_row_plaintext("old-s3cret"));

    let new_config = provider_with_password("new-s3cret-rotated");
    let rotated_blob =
        vault::rotate_provider_credentials(&kek, 1, user_id, &old_blob, &new_config, &FakeDns)
            .expect("rotate");
    let back: serde_json::Value = serde_json::from_slice(
        &vault::decrypt_vault(&kek, user_id, &rotated_blob).expect("decrypt"),
    )
    .unwrap();
    assert_eq!(back["provider"]["password"], "new-s3cret-rotated");
    assert_eq!(back["provider"]["host"], "news.example.com");
    assert_eq!(back["provider"]["username"], "alice");
    assert_eq!(back["provider"]["port"], 563);
    assert_eq!(back["provider"]["max_connections"], 4);
    assert_eq!(
        back["indexer"]["api_key"], "indexer-s3cret-key",
        "rotation must not drop the indexer secret"
    );
    assert_eq!(back["indexer"]["url"], "https://indexer.example.com/api");
    assert!(
        !vault::decrypt_vault(&kek, user_id, &rotated_blob)
            .expect("decrypt")
            .windows("old-s3cret".len())
            .any(|w| w == b"old-s3cret"),
        "old credential must stop working after rotation"
    );

    assert!(new_config.validate(&FakeDns).is_ok());
    assert!(vault::test_attempt_allowed(&[], now));

    assert_eq!(vault::provider_rotation_audit_action(), "vault.rotate");
}

#[test]
fn rotation_rejects_when_old_row_cannot_be_decrypted() {
    let foreign_blob =
        vault::encrypt_vault(&test_kek(), 1, "user-2", &full_row_plaintext("old-s3cret"))
            .expect("encrypt foreign");
    let new_config = provider_with_password("new-s3cret-rotated");
    let rotate = |user_id| {
        vault::rotate_provider_credentials(
            &test_kek(),
            1,
            user_id,
            &foreign_blob,
            &new_config,
            &FakeDns,
        )
    };

    assert_eq!(rotate("user-1").unwrap_err(), vault::VaultError::Crypto);
    rotate("user-2").expect("the row owner can rotate credentials");
}

#[test]
fn rotation_rejects_host_mismatch_against_stored_row() {
    let old_blob = seal(&full_row_plaintext("old-s3cret"));
    let mut new_config = provider_with_password("new-s3cret-rotated");
    new_config.host = "other.example.com".into();
    assert!(
        new_config.validate(&FakeDns).is_ok(),
        "mismatched host is itself valid — only the identity guard may reject"
    );
    assert!(
        vault::rotate_provider_credentials(
            &test_kek(),
            1,
            "user-1",
            &old_blob,
            &new_config,
            &FakeDns
        )
        .is_err(),
        "rotation must reject a host change (that is a fresh save)"
    );
}

#[test]
fn rotation_rejects_stored_row_without_bindable_identity() {
    let old_blob = seal(br#"{"password":"old-s3cret"}"#);
    let new_config = provider_with_password("new-s3cret-rotated");
    assert!(vault::rotate_provider_credentials(
        &test_kek(),
        1,
        "user-1",
        &old_blob,
        &new_config,
        &FakeDns
    )
    .is_err());
    let opaque_blob = seal(b"not-json");
    assert!(vault::rotate_provider_credentials(
        &test_kek(),
        1,
        "user-1",
        &opaque_blob,
        &new_config,
        &FakeDns,
    )
    .is_err());
}

#[test]
fn rotation_preserves_flat_row_extra_fields() {
    let flat = serde_json::to_vec(&serde_json::json!({
        "host": "news.example.com",
        "username": "alice",
        "password": "old-s3cret",
        "indexer_api_key": "flat-indexer-s3cret",
    }))
    .unwrap();
    let old_blob = seal(&flat);
    let new_config = provider_with_password("new-s3cret-rotated");
    let rotated = vault::rotate_provider_credentials(
        &test_kek(),
        1,
        "user-1",
        &old_blob,
        &new_config,
        &FakeDns,
    )
    .expect("rotate flat row");
    let back: serde_json::Value =
        serde_json::from_slice(&vault::decrypt_vault(&test_kek(), "user-1", &rotated).unwrap())
            .unwrap();
    assert_eq!(back["password"], "new-s3cret-rotated");
    assert_eq!(
        back["indexer_api_key"], "flat-indexer-s3cret",
        "flat-row extra fields must survive rotation"
    );
}

#[test]
fn rotation_rejects_transport_divergence_from_stored_row() {
    let old_blob = seal(&full_row_plaintext("old-s3cret"));

    let mut by_port = provider_with_password("new-s3cret-rotated");
    by_port.port = 119;
    by_port.tls = false;
    by_port.allow_insecure_plaintext = true;
    assert!(
        by_port.validate(&FakeDns).is_ok(),
        "divergent endpoint is itself valid — only the binding may reject"
    );
    assert!(vault::rotate_provider_credentials(
        &test_kek(),
        1,
        "user-1",
        &old_blob,
        &by_port,
        &FakeDns
    )
    .is_err());

    let plaintext_row = serde_json::json!({
        "provider": {
            "host": "news.example.com",
            "port": 119,
            "tls": false,
            "username": "alice",
            "password": "old-s3cret",
            "max_connections": 4,
            "allow_insecure_plaintext": true,
        },
        "indexer": {"url": "https://indexer.example.com/api", "api_key": "indexer-s3cret-key"},
    });
    let plaintext_blob = seal(&serde_json::to_vec(&plaintext_row).unwrap());

    let mut by_tls = provider_with_password("new-s3cret-rotated");
    by_tls.port = 119;
    by_tls.tls = true;
    by_tls.allow_insecure_plaintext = true;
    assert!(by_tls.validate(&FakeDns).is_ok());
    assert!(vault::rotate_provider_credentials(
        &test_kek(),
        1,
        "user-1",
        &plaintext_blob,
        &by_tls,
        &FakeDns
    )
    .is_err());

    let mut by_plaintext_opt_in = provider_with_password("new-s3cret-rotated");
    by_plaintext_opt_in.allow_insecure_plaintext = true;
    assert!(by_plaintext_opt_in.validate(&FakeDns).is_ok());
    assert!(vault::rotate_provider_credentials(
        &test_kek(),
        1,
        "user-1",
        &old_blob,
        &by_plaintext_opt_in,
        &FakeDns
    )
    .is_err());

    let mut by_max = provider_with_password("new-s3cret-rotated");
    by_max.max_connections = 8;
    assert!(vault::rotate_provider_credentials(
        &test_kek(),
        1,
        "user-1",
        &old_blob,
        &by_max,
        &FakeDns
    )
    .is_err());
}

#[test]
fn provider_auth_expired_code_is_documented() {
    assert_eq!(vault::PROVIDER_AUTH_EXPIRED_CODE, "provider_auth_expired");
    let body = vault::provider_auth_expired_body();
    assert!(body.contains("provider_auth_expired"));
    assert!(!body.contains("s3cret"));
}
