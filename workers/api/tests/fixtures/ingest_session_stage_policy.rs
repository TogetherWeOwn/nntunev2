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
