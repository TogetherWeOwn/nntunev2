use nntune_logging::{fields_from_json, looks_like_secret_value};

const REJECT: &[&str] = &[
    "  Bearer abc123",
    "\tToken x",
    "PASSWORD=hunter2",
    "Secret: hunter2",
    "API_KEY=xyz",
    "ghp_example",
    "xoxb-example",
];

#[test]
fn padded_and_case_variant_shapes_reject() {
    for value in REJECT {
        assert!(
            looks_like_secret_value(value),
            "accepted secret-shaped value {value:?}"
        );
        assert!(
            fields_from_json(serde_json::json!({"detail": value})).is_err(),
            "accepted secret-shaped value {value:?}"
        );
    }
}
