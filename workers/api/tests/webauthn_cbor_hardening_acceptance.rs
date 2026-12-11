use nntune_api::webauthn;

const RP: &str = "passkey.example.com";
const ORIGIN: &str = "https://passkey.example.com";
const CHALLENGE: &str = "synthetic-cbor-hardening-challenge";
const EXTRA_KEY: i64 = 99;

fn cbor_head(major: u8, value: u64, out: &mut Vec<u8>) {
    let marker = major << 5;
    if value < 24 {
        out.push(marker | value as u8);
    } else if value <= u8::MAX as u64 {
        out.push(marker | 24);
        out.push(value as u8);
    } else if value <= u16::MAX as u64 {
        out.push(marker | 25);
        out.extend_from_slice(&(value as u16).to_be_bytes());
    } else {
        out.push(marker | 26);
        out.extend_from_slice(&(value as u32).to_be_bytes());
    }
}

fn cbor_int(value: i64, out: &mut Vec<u8>) {
    if value >= 0 {
        cbor_head(0, value as u64, out);
    } else {
        cbor_head(1, (-1 - value) as u64, out);
    }
}

fn cbor_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    cbor_head(2, bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

fn cbor_text(text: &str, out: &mut Vec<u8>) {
    cbor_head(3, text.len() as u64, out);
    out.extend_from_slice(text.as_bytes());
}

fn test_signing_key(seed: u8) -> p256::ecdsa::SigningKey {
    p256::ecdsa::SigningKey::from_slice(&[seed; 32]).expect("fixed test key")
}

fn es256_cose_with_extra(key: &p256::ecdsa::SigningKey, extra_value: &[u8]) -> Vec<u8> {
    let point = key.verifying_key().to_sec1_point(false);
    let mut cose = Vec::new();
    cbor_head(5, 6, &mut cose);
    cbor_int(1, &mut cose);
    cbor_int(2, &mut cose);
    cbor_int(3, &mut cose);
    cbor_int(-7, &mut cose);
    cbor_int(-1, &mut cose);
    cbor_int(1, &mut cose);
    cbor_int(-2, &mut cose);
    cbor_bytes(point.x().expect("x coordinate"), &mut cose);
    cbor_int(-3, &mut cose);
    cbor_bytes(point.y().expect("y coordinate"), &mut cose);
    cbor_int(EXTRA_KEY, &mut cose);
    cose.extend_from_slice(extra_value);
    cose
}

fn nested_arrays(levels: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..levels {
        cbor_head(4, 1, &mut out);
    }
    cbor_int(0, &mut out);
    out
}

fn array_65() -> Vec<u8> {
    let mut out = Vec::new();
    cbor_head(4, 65, &mut out);
    for _ in 0..65 {
        cbor_int(0, &mut out);
    }
    out
}

fn map_33() -> Vec<u8> {
    let mut out = Vec::new();
    cbor_head(5, 33, &mut out);
    for i in 0..33 {
        cbor_int(1000 + i, &mut out);
        cbor_int(i, &mut out);
    }
    out
}

fn authenticator_data(cred_id: &[u8], cose: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    let mut data = Vec::new();
    data.extend_from_slice(&sha2::Sha256::digest(RP.as_bytes()));
    data.push(0x45);
    data.extend_from_slice(&0u32.to_be_bytes());
    data.extend_from_slice(&[0u8; 16]);
    data.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
    data.extend_from_slice(cred_id);
    data.extend_from_slice(cose);
    data
}

fn none_attestation(auth_data: &[u8]) -> Vec<u8> {
    let mut object = Vec::new();
    cbor_head(5, 3, &mut object);
    cbor_text("fmt", &mut object);
    cbor_text("none", &mut object);
    cbor_text("authData", &mut object);
    cbor_bytes(auth_data, &mut object);
    cbor_text("attStmt", &mut object);
    cbor_head(5, 0, &mut object);
    object
}

fn client_json() -> Vec<u8> {
    format!(
        r#"{{"type":"webauthn.create","challenge":"{CHALLENGE}","origin":"{ORIGIN}","crossOrigin":false}}"#
    )
    .into_bytes()
}

fn expect() -> webauthn::Expect<'static> {
    webauthn::Expect {
        rp_id: RP,
        origin: ORIGIN,
        challenge: CHALLENGE,
    }
}

fn attestation_for_extra(extra_value: &[u8], seed: u8) -> (Vec<u8>, Vec<u8>) {
    let key = test_signing_key(seed);
    let cose = es256_cose_with_extra(&key, extra_value);
    let auth_data = authenticator_data(b"hardening-cred", &cose);
    (none_attestation(&auth_data), client_json())
}

#[test]
fn nine_deep_nesting_rejected() {
    let (object, client_data) = attestation_for_extra(&nested_arrays(8), 41);
    assert_eq!(
        webauthn::verify_attestation(&object, &client_data, &expect()),
        Err(webauthn::WebAuthnError::Invalid),
        "9-deep CBOR nesting must be rejected"
    );
}

#[test]
fn eight_deep_nesting_verifies_control() {
    let (object, client_data) = attestation_for_extra(&nested_arrays(7), 42);
    let credential = webauthn::verify_attestation(&object, &client_data, &expect())
        .expect("8-deep nesting must verify");
    assert_eq!(credential.cred_id, b"hardening-cred");
}

#[test]
fn indefinite_length_item_rejected() {
    let (object, client_data) = attestation_for_extra(&[0x9f], 43);
    assert_eq!(
        webauthn::verify_attestation(&object, &client_data, &expect()),
        Err(webauthn::WebAuthnError::Invalid),
        "indefinite-length CBOR item must be rejected"
    );
}

#[test]
fn array_over_64_rejected() {
    let (object, client_data) = attestation_for_extra(&array_65(), 44);
    assert_eq!(
        webauthn::verify_attestation(&object, &client_data, &expect()),
        Err(webauthn::WebAuthnError::Invalid),
        "65-element array must be rejected"
    );
}

#[test]
fn map_over_32_rejected() {
    let (object, client_data) = attestation_for_extra(&map_33(), 45);
    assert_eq!(
        webauthn::verify_attestation(&object, &client_data, &expect()),
        Err(webauthn::WebAuthnError::Invalid),
        "33-entry map must be rejected"
    );
}
