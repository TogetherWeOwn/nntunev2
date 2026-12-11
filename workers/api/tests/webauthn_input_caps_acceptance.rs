use nntune_api::webauthn;

const MAX_INPUT_BYTES: usize = 16_384;
const MAX_SIGNATURE_BYTES: usize = 1024;

const RP: &str = "passkey.example.com";
const ORIGIN: &str = "https://passkey.example.com";
const CHALLENGE: &str = "synthetic-input-caps-challenge";
const BLOAT_KEY: i64 = 98;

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

fn es256_cose_with_bloat(key: &p256::ecdsa::SigningKey, bloat_len: usize) -> Vec<u8> {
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
    cbor_int(BLOAT_KEY, &mut cose);
    cbor_bytes(&vec![0u8; bloat_len], &mut cose);
    cose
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

fn assertion_auth_data(sign_count: u32) -> Vec<u8> {
    use sha2::Digest;
    let mut data = Vec::new();
    data.extend_from_slice(&sha2::Sha256::digest(RP.as_bytes()));
    data.push(0x05);
    data.extend_from_slice(&sign_count.to_be_bytes());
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

fn client_json_padded_to(ceremony_type: &str, target_len: usize) -> Vec<u8> {
    let prefix = format!(
        r#"{{"type":"{ceremony_type}","challenge":"{CHALLENGE}","origin":"{ORIGIN}","crossOrigin":false,"pad":""#
    );
    let suffix = "\"}";
    let unpadded = prefix.len() + suffix.len();
    assert!(
        unpadded <= target_len,
        "unpadded client JSON ({unpadded} bytes) already exceeds target {target_len}"
    );
    let mut out = String::with_capacity(target_len);
    out.push_str(&prefix);
    out.push_str(&"x".repeat(target_len - unpadded));
    out.push_str(suffix);
    let bytes = out.into_bytes();
    assert_eq!(bytes.len(), target_len, "padded client JSON length");
    bytes
}

fn small_client_json(ceremony_type: &str) -> Vec<u8> {
    format!(
        r#"{{"type":"{ceremony_type}","challenge":"{CHALLENGE}","origin":"{ORIGIN}","crossOrigin":false}}"#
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

fn es256_sign(key: &p256::ecdsa::SigningKey, auth_data: &[u8], client_data: &[u8]) -> Vec<u8> {
    use p256::ecdsa::signature::Signer;
    use sha2::Digest;
    let mut message = Vec::with_capacity(auth_data.len() + 32);
    message.extend_from_slice(auth_data);
    message.extend_from_slice(&sha2::Sha256::digest(client_data));
    let signature: p256::ecdsa::Signature = key.sign(&message);
    signature.to_der().as_bytes().to_vec()
}

fn attestation_sized_to(target_len: usize, seed: u8) -> Vec<u8> {
    let key = test_signing_key(seed);
    let mut bloat_len: usize = 16_000;
    for _ in 0..10 {
        let cose = es256_cose_with_bloat(&key, bloat_len);
        let auth_data = authenticator_data(b"cap-cred", &cose);
        let object = none_attestation(&auth_data);
        if object.len() == target_len {
            return object;
        }
        // Headers are width-stable here, so the delta applies 1:1.
        bloat_len = bloat_len
            .checked_add_signed(target_len as isize - object.len() as isize)
            .expect("bloat length stays in range");
    }
    panic!("attestation sizer did not converge on {target_len} bytes");
}

fn small_attestation(seed: u8) -> (Vec<u8>, Vec<u8>) {
    let key = test_signing_key(seed);
    let cose = es256_cose_with_bloat(&key, 0);
    let auth_data = authenticator_data(b"cap-cred", &cose);
    (
        none_attestation(&auth_data),
        small_client_json("webauthn.create"),
    )
}

#[test]
fn max_input_bytes_is_16_kib() {
    assert_eq!(
        MAX_INPUT_BYTES, 16_384,
        "MAX_INPUT_BYTES must stay exactly 16 KiB (16 * 1024)"
    );
}

#[test]
fn signature_cap_is_1024_bytes() {
    assert_eq!(
        MAX_SIGNATURE_BYTES, 1024,
        "inline assertion-signature cap must stay exactly 1024 bytes"
    );
}

#[test]
fn oversized_client_data_fails_closed() {
    let (object, _) = small_attestation(12);
    let client_data = client_json_padded_to("webauthn.create", MAX_INPUT_BYTES + 1);
    assert_eq!(
        webauthn::verify_attestation(&object, &client_data, &expect()),
        Err(webauthn::WebAuthnError::Invalid),
        "client_data_json over MAX_INPUT_BYTES must fail closed"
    );
}

#[test]
fn oversized_attestation_object_fails_closed() {
    let object = attestation_sized_to(MAX_INPUT_BYTES + 1, 14);
    let client_data = small_client_json("webauthn.create");
    assert_eq!(
        webauthn::verify_attestation(&object, &client_data, &expect()),
        Err(webauthn::WebAuthnError::Invalid),
        "attestation_object over MAX_INPUT_BYTES must fail closed"
    );
}

#[test]
fn oversized_authenticator_data_fails_closed() {
    let key = test_signing_key(17);
    let cose = es256_cose_with_bloat(&key, 0);
    let mut auth_data = assertion_auth_data(41);
    auth_data.resize(MAX_INPUT_BYTES + 1, 0u8);
    let client_data = small_client_json("webauthn.get");
    let signature = es256_sign(&key, &auth_data, &client_data);
    assert_eq!(
        webauthn::verify_assertion(&cose, 40, &auth_data, &client_data, &signature, &expect()),
        Err(webauthn::WebAuthnError::Invalid),
        "authenticator_data over MAX_INPUT_BYTES must fail closed"
    );
}

#[test]
fn oversized_signature_fails_closed() {
    let key = test_signing_key(18);
    let cose = es256_cose_with_bloat(&key, 0);
    let auth_data = assertion_auth_data(41);
    let client_data = small_client_json("webauthn.get");
    let mut signature = es256_sign(&key, &auth_data, &client_data);
    signature.resize(MAX_SIGNATURE_BYTES + 1, 0u8);
    assert_eq!(signature.len(), 1025);
    assert_eq!(
        webauthn::verify_assertion(&cose, 40, &auth_data, &client_data, &signature, &expect()),
        Err(webauthn::WebAuthnError::Invalid),
        "assertion signature over 1024 bytes must fail closed"
    );
}
