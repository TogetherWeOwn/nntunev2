use nntune_core::{
    media::{KeyMode, Profile, VerifiedHeader, PLAIN_CHUNK_SIZE},
    media_envelope::{wrap_scheme2, EnvelopeContext},
    origin_sealer::OriginSealer,
    playback_custody::{
        play_open_signature, play_open_verify, signature, CustodySnapshot, PlayClock, LEASE_PATH,
        MAX_PLAY_OPEN_BODY_BYTES, RESOLVE_PATH,
    },
    s3_signing::{encode_query_value, S3SigningKey},
};

const DATE: &str = "20261124T074000Z";
const HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const NAMES: &str = "host;range;x-amz-content-sha256;x-amz-date";

fn signing_fixture(date: &str) -> (S3SigningKey, String) {
    let key = S3SigningKey::new(
        "fixture-region".into(),
        "FIXTUREACCESS".into(),
        "fixture-secret".into(),
    )
    .expect("test fixture");
    let canonical = format!(
        "GET\n/bucket/media%20file\na=A%2BB&versionId=%2F\nhost:fixtures.invalid\nrange:bytes=0-9\nx-amz-content-sha256:{HASH}\nx-amz-date:{date}\n\n{NAMES}\n{HASH}"
    );
    (key, canonical)
}

#[test]
fn canonical_s3_signature_matches_independent_vector_without_debug_leakage() {
    let (key, canonical) = signing_fixture(DATE);
    let authorization = key.authorization(DATE, &canonical, NAMES).unwrap();
    let expected = "00d7c22571bc2fa006906f40756a79569c9bade5d3a1efe8f24c41a445b9703c";
    assert!(authorization.as_str() == format!(
        "AWS4-HMAC-SHA256 Credential=FIXTUREACCESS/20261124/fixture-region/s3/aws4_request, SignedHeaders={NAMES}, Signature={expected}"
    ));
    let rendered = format!("{authorization:?}");
    for sensitive in ["FIXTUREACCESS", "fixture-secret", expected] {
        assert!(!rendered.contains(sensitive));
    }
    assert_eq!(
        encode_query_value("a /+&=%é~"),
        "a%20%2F%2B%26%3D%25%C3%A9~"
    );
}

#[test]
fn s3_signer_refuses_noncanonical_targets_and_headers() {
    let (key, canonical) = signing_fixture(DATE);
    let cases = [
        ("a=A%2BB&versionId=%2F", "versionId=%2F&a=A%2BB"),
        ("media%20file", "media%20%66ile"),
        ("/bucket/media", "/bucket/../media"),
        ("a=A%2BB", "a=A+B"),
        ("a=A%2BB", "X-Amz-Expires=60&a=A%2BB"),
        ("fixtures.invalid", "fixtures.invalid\r"),
        ("bytes=0-9", " bytes=0-9"),
        ("range:bytes=0-9", "range:bytes=0-9\nrange:bytes=9-9"),
        (DATE, "20261124T074001Z"),
    ];
    for (from, to) in cases {
        let malformed = canonical.replace(from, to);
        assert!(
            key.authorization(DATE, &malformed, NAMES).is_none(),
            "accepted {to:?}"
        );
    }
    for names in ["host", "host;host", "host\r\nX-Test: bad"] {
        assert!(key.authorization(DATE, &canonical, names).is_none());
    }
}

#[test]
fn s3_signer_requires_a_real_utc_date_and_bound_payload_hash() {
    for date in [
        "20260229T074000Z",
        "19000229T074000Z",
        "20261124T240000Z",
        "20261124T076000Z",
    ] {
        let (key, canonical) = signing_fixture(date);
        assert!(
            key.authorization(date, &canonical, NAMES).is_none(),
            "accepted {date}"
        );
    }
    let (key, canonical) = signing_fixture("20000229T074000Z");
    assert!(key
        .authorization("20000229T074000Z", &canonical, NAMES)
        .is_some());
    let (key, canonical) = signing_fixture(DATE);
    for invalid in ["UNSIGNED-PAYLOAD", &HASH[..63], &HASH.to_ascii_uppercase()] {
        assert!(key
            .authorization(DATE, &canonical.replace(HASH, invalid), NAMES)
            .is_none());
    }
    let mismatched = canonical.strip_suffix(HASH).unwrap().to_owned() + &"0".repeat(64);
    assert!(key.authorization(DATE, &mismatched, NAMES).is_none());
}

fn custody_fixture() -> CustodySnapshot {
    let id = *b"aaaaaa@a\x80aaaaaaa";
    let context = EnvelopeContext {
        identities: [id; 6],
        plaintext_len: 1,
        header: [7; 48],
    };
    CustodySnapshot {
        bearer_sha256: [2; 32],
        catalogue_reference: id,
        reference_id: id,
        identities: context.identities,
        map_id: id,
        plaintext_len: 1,
        plaintext_sha256: [3; 32],
        bucket: "fixture-bucket".into(),
        key: "media/61616161616140618061616161616161/61616161616140618061616161616161".into(),
        media_version: "v+/%".into(),
        page_versions: vec!["p+/%".into()],
        usable_until_unix: 1_900_000_000,
        header: context.header.to_vec(),
        envelope_record: wrap_scheme2(&[5; 32], &context, &[6; 32])
            .expect("test fixture")
            .to_vec(),
        page_hashes: vec![[4; 32]],
    }
}

#[test]
fn custody_pins_refuse_inconsistent_binding_metadata() {
    let mut snapshot = custody_fixture();
    assert!(snapshot.pins().is_some());
    snapshot.page_hashes.clear();
    assert!(snapshot.pins().is_some());
    let cases: [fn(&mut CustodySnapshot); 10] = [
        |s| s.catalogue_reference[0] ^= 1,
        |s| s.key.push('/'),
        |s| s.bucket.push('/'),
        |s| s.header[0] ^= 1,
        |s| s.identities[0][0] ^= 1,
        |s| s.map_id[6] = 0,
        |s| {
            s.envelope_record.pop();
        },
        |s| s.media_version = "null".into(),
        |s| s.page_versions[0].push('\r'),
        |s| s.page_versions.clear(),
    ];
    for (i, change) in cases.into_iter().enumerate() {
        let mut snapshot = custody_fixture();
        change(&mut snapshot);
        assert!(snapshot.pins().is_none(), "accepted custody case {i}");
    }
}

#[test]
fn custody_macs_require_a_bounded_bearer_and_bind_the_operation() {
    let secret = [3; 32];
    let resolve = signature(&secret, RESOLVE_PATH, "v4.payload.signature").unwrap();
    assert_ne!(
        Some(resolve),
        signature(&secret, LEASE_PATH, "v4.payload.signature")
    );
    assert_ne!(
        Some(resolve),
        signature(&secret, RESOLVE_PATH, "v4.payload.changed")
    );
    assert!(signature(&secret, RESOLVE_PATH, &"a".repeat(1800)).is_some());
    for invalid in [
        "",
        "v4.with\nnewline",
        "v4.with space",
        "v4.é",
        &"a".repeat(1801),
    ] {
        assert!(signature(&secret, RESOLVE_PATH, invalid).is_none());
    }
    assert!(signature(&secret[..31], RESOLVE_PATH, "v4.payload.signature").is_none());
    assert!(signature(&secret, "/not-a-custody-path", "v4.payload.signature").is_none());

    let open = play_open_signature(&secret, br#"{"play_id":"p"}"#).unwrap();
    assert_ne!(
        Some(open),
        play_open_signature(&secret, br#"{"play_id":"q"}"#)
    );
    assert_ne!(
        Some(open),
        play_open_signature(&[4; 32], br#"{"play_id":"p"}"#)
    );
    assert!(play_open_signature(&secret, b"").is_none());
    assert!(play_open_signature(&secret[..31], b"{}").is_none());
    let body = br#"{"play_id":"p"}"#;
    let tag = play_open_signature(&secret, body).unwrap();
    assert!(play_open_verify(&secret, body, &tag));
    assert!(!play_open_verify(&secret, br#"{"play_id":"q"}"#, &tag));
    assert!(!play_open_verify(&[4; 32], body, &tag));
    assert!(!play_open_verify(&secret, body, &tag[..31]));
    let long = vec![b'x'; MAX_PLAY_OPEN_BODY_BYTES + 1];
    assert!(play_open_signature(&secret, &long).is_none());
}

#[test]
fn resolve_clock_rides_in_headers_and_never_in_the_snapshot_body() {
    let clock = PlayClock {
        slot: 3,
        duration_ms: 215_000.try_into().unwrap(),
    };
    let [(slot_name, slot), (duration_name, duration)] = clock.headers();
    assert_eq!(
        (slot_name, duration_name),
        ("x-nntune-lease-slot", "x-nntune-track-duration-ms")
    );
    assert_eq!(
        PlayClock::from_headers(Some(&slot), Some(&duration)),
        Some(clock)
    );
    for (slot, duration) in [
        (None, Some("1")),
        (Some("0"), None),
        (Some("+1"), Some("1")),
        (Some("0"), Some("0")),
        (Some("-1"), Some("1")),
        (Some("0"), Some("1.5")),
    ] {
        assert_eq!(PlayClock::from_headers(slot, duration), None);
    }
    let mut body = serde_json::to_value(custody_fixture()).unwrap();
    body["slot"] = 3.into();
    assert!(serde_json::from_value::<CustodySnapshot>(body).is_err());
}

#[test]
fn origin_output_requires_exact_authenticated_wire_length() {
    let mut origin = OriginSealer::new(PLAIN_CHUNK_SIZE + 1).unwrap();
    let header = origin.header();
    assert_eq!(format!("{:?}", origin.key()), "FileKey(<redacted>)");
    let mut wire = header.to_bytes().to_vec();
    let first = vec![7; PLAIN_CHUNK_SIZE as usize];
    wire.extend(origin.seal_chunk(&first).unwrap().bytes);
    wire.extend(origin.seal_chunk(&[8]).unwrap().bytes);
    let verified =
        VerifiedHeader::verify(&Profile::nntune(), KeyMode::Random, origin.key(), &header).unwrap();
    let reader = verified.reader(PLAIN_CHUNK_SIZE + 1).unwrap();
    assert!(reader.verify_all(wire.as_slice()).is_ok());
    let last = wire.len() - 1;
    assert!(reader.verify_all(&wire[..last]).is_err());
    wire[last] ^= 1;
    assert!(reader.verify_all(wire.as_slice()).is_err());
}
