use nntune_stream::trace::{FieldRejection, LogFields};

#[test]
fn email_shaped_values_yield_exactly_pii_value() {
    for value in [
        "a@example.com",
        "user+tag@mail.example.co",
        "first.last@example.org",
    ] {
        let mut fields = LogFields::new();
        let err = fields
            .insert_str("contact", value)
            .expect_err("email-shaped value must be rejected");
        assert_eq!(
            err,
            FieldRejection::PiiValue,
            "email-shaped value {value:?} must yield PiiValue"
        );
    }
}

#[test]
fn ip_shaped_values_yield_exactly_ip_value() {
    for value in ["192.0.2.1", "198.51.100.23", "203.0.113.45"] {
        let mut fields = LogFields::new();
        let err = fields
            .insert_str("host", value)
            .expect_err("IPv4-shaped value must be rejected");
        assert_eq!(
            err,
            FieldRejection::IpValue,
            "IPv4-shaped value {value:?} must yield IpValue"
        );
    }
    for value in [
        "::1",
        "2001:db8::1",
        "2001:0db8:0000:0000:0000:0000:0000:0001",
    ] {
        let mut fields = LogFields::new();
        let err = fields
            .insert_str("host", value)
            .expect_err("IPv6-shaped value must be rejected");
        assert_eq!(
            err,
            FieldRejection::IpValue,
            "IPv6-shaped value {value:?} must yield IpValue"
        );
    }
}

#[test]
fn near_miss_shapes_do_not_take_pii_or_ip_arms() {
    for (key, value) in [
        ("contact", "user@"),
        ("contact", "user@nodot"),
        ("contact", "not-an-email"),
        ("host", "999.999.999.999"),
        ("host", "256.0.2.1"),
        ("host", "1.2.3"),
    ] {
        let mut fields = LogFields::new();
        assert!(
            fields.insert_str(key, value).is_ok(),
            "near-miss shape {value:?} must not take the Pii/Ip arms"
        );
    }
}
