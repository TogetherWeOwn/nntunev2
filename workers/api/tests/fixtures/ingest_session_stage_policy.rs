use super::*;

#[test]
fn bounds_and_authenticates_a_staging_grant() {
    let id = "12345678-1234-4123-8123-123456789abc";
    let pepper = b"synthetic staging credential pepper";
    let grant =
        serde_json::json!({ "id": "fixture", "hmac_sha256": credential_hmac("fixture", pepper) });
    let mut body = serde_json::json!({
        "environment": id, "library": id, "configuration": id, "root_version": id,
        "credentials": [grant],
    });
    let policy = StagePolicy::parse(&body.to_string()).unwrap();
    assert_eq!(policy.credential("fixture", pepper), Some("fixture"));
    assert_eq!(policy.credential("wrong", pepper), None);
    assert_eq!(
        [
            policy.environment,
            policy.library,
            policy.configuration,
            policy.root_version
        ],
        [uuid(id).unwrap(); 4]
    );
    body["credentials"] = serde_json::json!([grant, grant]);
    assert!(StagePolicy::parse(&body.to_string()).is_none());
}

#[test]
fn production_fulfilment_needs_each_playback_pin_and_switch() {
    let pins = [
        "12345678-1234-4123-8123-123456789ab1",
        "12345678-1234-4123-8123-123456789ab2",
        "12345678-1234-4123-8123-123456789ab3",
        "12345678-1234-4123-8123-123456789ab4",
    ];
    let [environment, library, configuration, root_version] = pins.map(|pin| uuid(pin).unwrap());
    let policy = StagePolicy {
        environment,
        library,
        configuration,
        root_version,
        credentials: Vec::new(),
    };
    let root = [7; 32];
    let supplied = pins.map(Some);
    let admits = |playback, audio, pins, playback_root| {
        policy.admits_production_fulfilment(playback, audio, pins, &root, playback_root)
    };
    assert!(admits(Some("true"), Some("1"), supplied, &root));
    assert!(!admits(Some("false"), Some("1"), supplied, &root));
    assert!(!admits(Some("true"), None, supplied, &root));
    assert!(!admits(Some("true"), Some("1"), supplied, &[8; 32]));
    for index in 0..supplied.len() {
        let mut wrong = supplied;
        wrong[index] = supplied[(index + 1) % supplied.len()];
        assert!(!admits(Some("true"), Some("1"), wrong, &root));
    }
}

#[test]
fn only_a_deadline_after_an_accepted_login_is_busy() {
    assert_eq!(
        RoleConnectError::from_probe("deadline", "role_query"),
        RoleConnectError::Busy
    );
    for (class, phase) in [
        ("deadline", "hyperdrive_binding"),
        ("deadline", "edge_connect"),
        ("deadline", "postgres_startup_auth"),
        ("missing_or_invalid_binding", "hyperdrive_binding"),
        ("socket", "edge_connect"),
        ("authentication", "postgres_startup_auth"),
        ("postgres", "postgres_startup_auth"),
        ("connection_closed", "role_query"),
        ("database_mismatch", "role_query"),
        ("user_mismatch", "role_query"),
    ] {
        assert_eq!(
            RoleConnectError::from_probe(class, phase),
            RoleConnectError::Setup,
            "{class} at {phase}"
        );
    }
}
