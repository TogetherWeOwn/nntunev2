use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const MAX_INPUT_BYTES: usize = 16 * 1024;
/// authenticatorData flag bits (WebAuthn §6.1).
const FLAG_USER_PRESENT: u8 = 0x01;
const FLAG_USER_VERIFIED: u8 = 0x04;
const FLAG_BACKUP_ELIGIBLE: u8 = 0x08;
const FLAG_BACKUP_STATE: u8 = 0x10;
const FLAG_ATTESTED_CREDENTIAL_DATA: u8 = 0x40;
const FLAG_EXTENSION_DATA: u8 = 0x80;
const MAX_CBOR_DEPTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebAuthnError {
    Invalid,
}

pub struct Expect<'a> {
    pub rp_id: &'a str,
    pub origin: &'a str,
    pub challenge: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredCredential {
    pub cred_id: Vec<u8>,
    pub public_key_cose: Vec<u8>,
    pub sign_count: u32,
}

#[derive(Debug, Clone, PartialEq)]
enum Cbor {
    Int(i64),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Cbor>),
    Map(Vec<(Cbor, Cbor)>),
    Simple(u8),
}

impl Cbor {
    fn as_int(&self) -> Option<i64> {
        match self {
            Cbor::Int(v) => Some(*v),
            _ => None,
        }
    }
    fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Cbor::Bytes(b) => Some(b),
            _ => None,
        }
    }
    fn as_text(&self) -> Option<&str> {
        match self {
            Cbor::Text(t) => Some(t),
            _ => None,
        }
    }
    fn as_map(&self) -> Option<&Vec<(Cbor, Cbor)>> {
        match self {
            Cbor::Map(m) => Some(m),
            _ => None,
        }
    }
}

fn cbor_read_arg(bytes: &[u8], pos: &mut usize, info: u8) -> Result<u64, WebAuthnError> {
    let take = |bytes: &[u8], pos: &mut usize, n: usize| -> Result<u64, WebAuthnError> {
        let end = pos.checked_add(n).ok_or(WebAuthnError::Invalid)?;
        if end > bytes.len() {
            return Err(WebAuthnError::Invalid);
        }
        let mut v = 0u64;
        for &b in &bytes[*pos..end] {
            v = (v << 8) | b as u64;
        }
        *pos = end;
        Ok(v)
    };
    match info {
        0..=23 => Ok(info as u64),
        24 => take(bytes, pos, 1),
        25 => take(bytes, pos, 2),
        26 => take(bytes, pos, 4),
        27 => take(bytes, pos, 8),
        _ => Err(WebAuthnError::Invalid),
    }
}

fn cbor_parse_at(bytes: &[u8], pos: &mut usize, depth: usize) -> Result<Cbor, WebAuthnError> {
    if depth > MAX_CBOR_DEPTH || *pos >= bytes.len() {
        return Err(WebAuthnError::Invalid);
    }
    let head = bytes[*pos];
    *pos += 1;
    let major = head >> 5;
    let info = head & 0x1f;
    match major {
        0 => {
            let v = cbor_read_arg(bytes, pos, info)?;
            i64::try_from(v)
                .map(Cbor::Int)
                .map_err(|_| WebAuthnError::Invalid)
        }
        1 => {
            let v = cbor_read_arg(bytes, pos, info)?;
            let v = i64::try_from(v).map_err(|_| WebAuthnError::Invalid)?;
            Ok(Cbor::Int(-1 - v))
        }
        2 | 3 => {
            let len = usize::try_from(cbor_read_arg(bytes, pos, info)?)
                .map_err(|_| WebAuthnError::Invalid)?;
            let end = pos.checked_add(len).ok_or(WebAuthnError::Invalid)?;
            if end > bytes.len() {
                return Err(WebAuthnError::Invalid);
            }
            let raw = bytes[*pos..end].to_vec();
            *pos = end;
            if major == 2 {
                Ok(Cbor::Bytes(raw))
            } else {
                String::from_utf8(raw)
                    .map(Cbor::Text)
                    .map_err(|_| WebAuthnError::Invalid)
            }
        }
        4 => {
            let count = usize::try_from(cbor_read_arg(bytes, pos, info)?)
                .map_err(|_| WebAuthnError::Invalid)?;
            if count > 64 {
                return Err(WebAuthnError::Invalid);
            }
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(cbor_parse_at(bytes, pos, depth + 1)?);
            }
            Ok(Cbor::Array(items))
        }
        5 => {
            let count = usize::try_from(cbor_read_arg(bytes, pos, info)?)
                .map_err(|_| WebAuthnError::Invalid)?;
            if count > 32 {
                return Err(WebAuthnError::Invalid);
            }
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                let k = cbor_parse_at(bytes, pos, depth + 1)?;
                if entries.iter().any(|(existing, _)| *existing == k) {
                    return Err(WebAuthnError::Invalid);
                }
                let v = cbor_parse_at(bytes, pos, depth + 1)?;
                entries.push((k, v));
            }
            Ok(Cbor::Map(entries))
        }
        7 => {
            // Only simple values are tolerated (floats rejected): nothing
            // in WebAuthn attestation/assertion needs them.
            if info >= 25 {
                return Err(WebAuthnError::Invalid);
            }
            let v = cbor_read_arg(bytes, pos, info)?;
            u8::try_from(v)
                .map(Cbor::Simple)
                .map_err(|_| WebAuthnError::Invalid)
        }
        _ => Err(WebAuthnError::Invalid),
    }
}

fn cbor_parse(bytes: &[u8]) -> Result<Cbor, WebAuthnError> {
    let mut pos = 0usize;
    let value = cbor_parse_at(bytes, &mut pos, 0)?;
    if pos != bytes.len() {
        return Err(WebAuthnError::Invalid);
    }
    Ok(value)
}

fn map_get_text<'a>(map: &'a [(Cbor, Cbor)], key: &str) -> Option<&'a Cbor> {
    map.iter()
        .find(|(k, _)| k.as_text() == Some(key))
        .map(|(_, v)| v)
}

fn map_get_int(map: &[(Cbor, Cbor)], key: i64) -> Option<&Cbor> {
    map.iter()
        .find(|(k, _)| k.as_int() == Some(key))
        .map(|(_, v)| v)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoseKey {
    Es256 { x: [u8; 32], y: [u8; 32] },
    EdDsa { x: [u8; 32] },
}

impl CoseKey {
    fn alg(&self) -> i64 {
        match self {
            CoseKey::Es256 { .. } => -7,
            CoseKey::EdDsa { .. } => -8,
        }
    }
}

fn parse_cose_key(bytes: &[u8]) -> Result<CoseKey, WebAuthnError> {
    let value = cbor_parse(bytes)?;
    let map = value.as_map().ok_or(WebAuthnError::Invalid)?;
    let kty = map_get_int(map, 1)
        .and_then(Cbor::as_int)
        .ok_or(WebAuthnError::Invalid)?;
    let alg = map_get_int(map, 3)
        .and_then(Cbor::as_int)
        .ok_or(WebAuthnError::Invalid)?;
    let crv = map_get_int(map, -1)
        .and_then(Cbor::as_int)
        .ok_or(WebAuthnError::Invalid)?;
    let x = map_get_int(map, -2)
        .and_then(Cbor::as_bytes)
        .ok_or(WebAuthnError::Invalid)?;
    match (kty, alg, crv) {
        (2, -7, 1) => {
            let y = map_get_int(map, -3)
                .and_then(Cbor::as_bytes)
                .ok_or(WebAuthnError::Invalid)?;
            let x: [u8; 32] = x.try_into().map_err(|_| WebAuthnError::Invalid)?;
            let y: [u8; 32] = y.try_into().map_err(|_| WebAuthnError::Invalid)?;
            let point = p256::Sec1Point::from_affine_coordinates(
                &p256::FieldBytes::from(x),
                &p256::FieldBytes::from(y),
                false,
            );
            p256::ecdsa::VerifyingKey::from_sec1_point(&point)
                .map_err(|_| WebAuthnError::Invalid)?;
            Ok(CoseKey::Es256 { x, y })
        }
        (1, -8, 6) => {
            let x: [u8; 32] = x.try_into().map_err(|_| WebAuthnError::Invalid)?;
            let key =
                ed25519_dalek::VerifyingKey::from_bytes(&x).map_err(|_| WebAuthnError::Invalid)?;
            if key.is_weak() {
                return Err(WebAuthnError::Invalid);
            }
            Ok(CoseKey::EdDsa { x })
        }
        _ => Err(WebAuthnError::Invalid),
    }
}

fn verify_signature(key: &CoseKey, message: &[u8], signature: &[u8]) -> Result<(), WebAuthnError> {
    match key {
        CoseKey::Es256 { x, y } => {
            use p256::ecdsa::signature::Verifier;
            let point = p256::Sec1Point::from_affine_coordinates(
                &p256::FieldBytes::from(*x),
                &p256::FieldBytes::from(*y),
                false,
            );
            let verifying = p256::ecdsa::VerifyingKey::from_sec1_point(&point)
                .map_err(|_| WebAuthnError::Invalid)?;
            // WebAuthn ES256 signatures are ASN.1 DER.
            let sig =
                p256::ecdsa::Signature::from_der(signature).map_err(|_| WebAuthnError::Invalid)?;
            verifying
                .verify(message, &sig)
                .map_err(|_| WebAuthnError::Invalid)
        }
        CoseKey::EdDsa { x } => {
            let verifying =
                ed25519_dalek::VerifyingKey::from_bytes(x).map_err(|_| WebAuthnError::Invalid)?;
            let sig_bytes: [u8; 64] = signature.try_into().map_err(|_| WebAuthnError::Invalid)?;
            let sig = ed25519_dalek::Signature::from_bytes(&sig_bytes);
            verifying
                .verify_strict(message, &sig)
                .map_err(|_| WebAuthnError::Invalid)
        }
    }
}

fn ct_eq_str(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).unwrap_u8() == 1
}

fn verify_client_data(
    client_data_json: &[u8],
    expected_type: &str,
    expect: &Expect<'_>,
) -> Result<(), WebAuthnError> {
    if client_data_json.len() > MAX_INPUT_BYTES
        || client_data_json
            .iter()
            .copied()
            .find(|b| !b.is_ascii_whitespace())
            != Some(b'{')
    {
        return Err(WebAuthnError::Invalid);
    }
    let data: ClientData =
        serde_json::from_slice(client_data_json).map_err(|_| WebAuthnError::Invalid)?;
    if data.cross_origin
        || !ct_eq_str(&data.ceremony_type, expected_type)
        || !ct_eq_str(&data.challenge, expect.challenge)
        || !ct_eq_str(&data.origin, expect.origin)
    {
        return Err(WebAuthnError::Invalid);
    }
    Ok(())
}

struct AuthData {
    sign_count: u32,
    attested: Option<RegisteredCredential>,
}

fn parse_auth_data(
    bytes: &[u8],
    expect: &Expect<'_>,
    attested: bool,
) -> Result<AuthData, WebAuthnError> {
    if bytes.len() < 37 {
        return Err(WebAuthnError::Invalid);
    }
    let rp_hash = Sha256::digest(expect.rp_id.as_bytes());
    if bytes[..32].ct_eq(&rp_hash[..]).unwrap_u8() != 1 {
        return Err(WebAuthnError::Invalid);
    }
    let flags = bytes[32];
    let user_present = flags & FLAG_USER_PRESENT != 0;
    let user_verified = flags & FLAG_USER_VERIFIED != 0;
    let has_attested = flags & FLAG_ATTESTED_CREDENTIAL_DATA != 0;
    let invalid_backup = flags & FLAG_BACKUP_STATE != 0 && flags & FLAG_BACKUP_ELIGIBLE == 0;
    if !user_present || !user_verified || has_attested != attested || invalid_backup {
        return Err(WebAuthnError::Invalid);
    }
    let sign_count = u32::from_be_bytes([bytes[33], bytes[34], bytes[35], bytes[36]]);
    if !attested {
        verify_extension_data(flags, &bytes[37..])?;
        return Ok(AuthData {
            sign_count,
            attested: None,
        });
    }
    // AAGUID(16) || credIdLen(2 BE) || credId || COSE public key (CBOR)
    if bytes.len() < 37 + 18 {
        return Err(WebAuthnError::Invalid);
    }
    let cred_id_len = u16::from_be_bytes([bytes[53], bytes[54]]) as usize;
    if cred_id_len == 0 || cred_id_len > 1024 {
        return Err(WebAuthnError::Invalid);
    }
    let cred_id_start: usize = 55;
    let cred_id_end = cred_id_start
        .checked_add(cred_id_len)
        .ok_or(WebAuthnError::Invalid)?;
    if cred_id_end >= bytes.len() {
        return Err(WebAuthnError::Invalid);
    }
    let cred_id = bytes[cred_id_start..cred_id_end].to_vec();
    let mut pos = cred_id_end;
    let cose = cbor_parse_at(bytes, &mut pos, 0)?;
    verify_extension_data(flags, &bytes[pos..])?;
    let public_key_cose = bytes[cred_id_end..pos].to_vec();
    drop(cose);
    parse_cose_key(&public_key_cose)?;
    Ok(AuthData {
        sign_count,
        attested: Some(RegisteredCredential {
            cred_id,
            public_key_cose,
            sign_count,
        }),
    })
}

fn signed_message(auth_data: &[u8], client_data_json: &[u8]) -> Vec<u8> {
    let client_hash = Sha256::digest(client_data_json);
    let mut msg = Vec::with_capacity(auth_data.len() + client_hash.len());
    msg.extend_from_slice(auth_data);
    msg.extend_from_slice(&client_hash);
    msg
}

pub fn verify_attestation(
    attestation_object: &[u8],
    client_data_json: &[u8],
    expect: &Expect<'_>,
) -> Result<RegisteredCredential, WebAuthnError> {
    if attestation_object.len() > MAX_INPUT_BYTES {
        return Err(WebAuthnError::Invalid);
    }
    verify_client_data(client_data_json, "webauthn.create", expect)?;
    let value = cbor_parse(attestation_object)?;
    let map = value.as_map().ok_or(WebAuthnError::Invalid)?;
    let fmt = map_get_text(map, "fmt")
        .and_then(Cbor::as_text)
        .ok_or(WebAuthnError::Invalid)?;
    let auth_data_bytes = map_get_text(map, "authData")
        .and_then(Cbor::as_bytes)
        .ok_or(WebAuthnError::Invalid)?;
    let att_stmt = map_get_text(map, "attStmt")
        .and_then(Cbor::as_map)
        .ok_or(WebAuthnError::Invalid)?;
    let auth_data_bytes = auth_data_bytes.to_vec();
    let parsed = parse_auth_data(&auth_data_bytes, expect, true)?;
    let credential = parsed.attested.ok_or(WebAuthnError::Invalid)?;
    match fmt {
        "none" => {
            if !att_stmt.is_empty() {
                return Err(WebAuthnError::Invalid);
            }
        }
        "packed" => {
            if map_get_text(att_stmt, "x5c").is_some() {
                return Err(WebAuthnError::Invalid);
            }
            let alg = map_get_text(att_stmt, "alg")
                .and_then(Cbor::as_int)
                .ok_or(WebAuthnError::Invalid)?;
            let sig = map_get_text(att_stmt, "sig")
                .and_then(Cbor::as_bytes)
                .ok_or(WebAuthnError::Invalid)?;
            let key = parse_cose_key(&credential.public_key_cose)?;
            if alg != key.alg() {
                return Err(WebAuthnError::Invalid);
            }
            verify_signature(
                &key,
                &signed_message(&auth_data_bytes, client_data_json),
                sig,
            )?;
        }
        _ => return Err(WebAuthnError::Invalid),
    }
    Ok(credential)
}

pub fn verify_assertion(
    public_key_cose: &[u8],
    stored_sign_count: u32,
    authenticator_data: &[u8],
    client_data_json: &[u8],
    signature: &[u8],
    expect: &Expect<'_>,
) -> Result<u32, WebAuthnError> {
    if authenticator_data.len() > MAX_INPUT_BYTES || signature.len() > 1024 {
        return Err(WebAuthnError::Invalid);
    }
    verify_client_data(client_data_json, "webauthn.get", expect)?;
    let parsed = parse_auth_data(authenticator_data, expect, false)?;
    let key = parse_cose_key(public_key_cose)?;
    verify_signature(
        &key,
        &signed_message(authenticator_data, client_data_json),
        signature,
    )?;
    // Authenticators without a counter always report 0 (WebAuthn §6.1.1).
    if (parsed.sign_count != 0 || stored_sign_count != 0) && parsed.sign_count <= stored_sign_count
    {
        return Err(WebAuthnError::Invalid);
    }
    Ok(parsed.sign_count)
}

#[derive(serde::Deserialize)]
struct ClientData {
    #[serde(rename = "type")]
    ceremony_type: String,
    challenge: String,
    origin: String,
    #[serde(default, rename = "crossOrigin")]
    cross_origin: bool,
}

fn verify_extension_data(flags: u8, bytes: &[u8]) -> Result<(), WebAuthnError> {
    if flags & FLAG_EXTENSION_DATA == 0 {
        return if flags & FLAG_ATTESTED_CREDENTIAL_DATA != 0 && !bytes.is_empty() {
            Err(WebAuthnError::Invalid)
        } else {
            Ok(())
        };
    }
    match cbor_parse(bytes)? {
        Cbor::Map(entries) if entries.iter().all(|(key, _)| key.as_text().is_some()) => Ok(()),
        _ => Err(WebAuthnError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::{signature::Signer, Signature as EsSignature, SigningKey as EsSigningKey};

    const RP: &str = "example.com";
    const ORIGIN: &str = "https://example.com";
    const CHALLENGE: &str = "test-challenge-value";

    fn expect() -> Expect<'static> {
        Expect {
            rp_id: RP,
            origin: ORIGIN,
            challenge: CHALLENGE,
        }
    }

    fn enc_head(major: u8, v: u64, out: &mut Vec<u8>) {
        let m = major << 5;
        if v < 24 {
            out.push(m | v as u8);
        } else if v <= u8::MAX as u64 {
            out.push(m | 24);
            out.push(v as u8);
        } else if v <= u16::MAX as u64 {
            out.push(m | 25);
            out.extend_from_slice(&(v as u16).to_be_bytes());
        } else {
            out.push(m | 26);
            out.extend_from_slice(&(v as u32).to_be_bytes());
        }
    }
    fn enc_int(v: i64, out: &mut Vec<u8>) {
        if v >= 0 {
            enc_head(0, v as u64, out);
        } else {
            enc_head(1, (-1 - v) as u64, out);
        }
    }
    fn enc_bytes(b: &[u8], out: &mut Vec<u8>) {
        enc_head(2, b.len() as u64, out);
        out.extend_from_slice(b);
    }
    fn enc_text(t: &str, out: &mut Vec<u8>) {
        enc_head(3, t.len() as u64, out);
        out.extend_from_slice(t.as_bytes());
    }
    fn enc_map_header(n: u64, out: &mut Vec<u8>) {
        enc_head(5, n, out);
    }

    fn es256_keypair() -> (EsSigningKey, Vec<u8>) {
        let signing = EsSigningKey::from_slice(&[7u8; 32]).unwrap();
        let verifying = signing.verifying_key();
        let point = verifying.to_sec1_point(false);
        let x = point.x().unwrap();
        let y = point.y().unwrap();
        let mut cose = Vec::new();
        enc_map_header(5, &mut cose);
        enc_int(1, &mut cose);
        enc_int(2, &mut cose);
        enc_int(3, &mut cose);
        enc_int(-7, &mut cose);
        enc_int(-1, &mut cose);
        enc_int(1, &mut cose);
        enc_int(-2, &mut cose);
        enc_bytes(x, &mut cose);
        enc_int(-3, &mut cose);
        enc_bytes(y, &mut cose);
        (signing, cose)
    }

    fn client_data(type_: &str, challenge: &str, origin: &str) -> Vec<u8> {
        format!(
            r#"{{"type":"{}","challenge":"{}","origin":"{}","crossOrigin":false}}"#,
            type_, challenge, origin
        )
        .into_bytes()
    }

    fn auth_data(flags: u8, sign_count: u32, attested: Option<(&[u8], &[u8])>) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&Sha256::digest(RP.as_bytes()));
        out.push(flags);
        out.extend_from_slice(&sign_count.to_be_bytes());
        if let Some((cred_id, cose)) = attested {
            out.extend_from_slice(&[0u8; 16]);
            out.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
            out.extend_from_slice(cred_id);
            out.extend_from_slice(cose);
        }
        out
    }

    fn attestation(fmt: &str, auth: &[u8], stmt: Vec<u8>) -> Vec<u8> {
        let mut out = Vec::new();
        enc_map_header(3, &mut out);
        enc_text("fmt", &mut out);
        enc_text(fmt, &mut out);
        enc_text("authData", &mut out);
        enc_bytes(auth, &mut out);
        enc_text("attStmt", &mut out);
        out.extend_from_slice(&stmt);
        out
    }

    fn empty_map() -> Vec<u8> {
        let mut v = Vec::new();
        enc_map_header(0, &mut v);
        v
    }

    #[test]
    fn attestation_none_registers_es256_credential() {
        let (_sk, cose) = es256_keypair();
        let auth = auth_data(0x45, 3, Some((b"cred-1", &cose)));
        let obj = attestation("none", &auth, empty_map());
        let cred = verify_attestation(
            &obj,
            &client_data("webauthn.create", CHALLENGE, ORIGIN),
            &expect(),
        )
        .unwrap();
        assert_eq!(cred.cred_id, b"cred-1");
        assert_eq!(cred.public_key_cose, cose);
        assert_eq!(cred.sign_count, 3);
    }

    #[test]
    fn attestation_packed_self_verifies_signature() {
        let (sk, cose) = es256_keypair();
        let auth = auth_data(0x45, 0, Some((b"cred-2", &cose)));
        let cd = client_data("webauthn.create", CHALLENGE, ORIGIN);
        let sig: EsSignature = sk.sign(&signed_message(&auth, &cd));
        let mut stmt = Vec::new();
        enc_map_header(2, &mut stmt);
        enc_text("alg", &mut stmt);
        enc_int(-7, &mut stmt);
        enc_text("sig", &mut stmt);
        enc_bytes(sig.to_der().as_bytes(), &mut stmt);
        let obj = attestation("packed", &auth, stmt);
        assert!(verify_attestation(&obj, &cd, &expect()).is_ok());
    }

    #[test]
    fn attestation_packed_with_x5c_is_rejected() {
        let (sk, cose) = es256_keypair();
        let auth = auth_data(0x45, 0, Some((b"cred-3", &cose)));
        let cd = client_data("webauthn.create", CHALLENGE, ORIGIN);
        let sig: EsSignature = sk.sign(&signed_message(&auth, &cd));
        let mut stmt = Vec::new();
        enc_map_header(3, &mut stmt);
        enc_text("alg", &mut stmt);
        enc_int(-7, &mut stmt);
        enc_text("sig", &mut stmt);
        enc_bytes(sig.to_der().as_bytes(), &mut stmt);
        enc_text("x5c", &mut stmt);
        enc_head(4, 1, &mut stmt);
        enc_bytes(b"not-a-cert", &mut stmt);
        let obj = attestation("packed", &auth, stmt);
        assert!(verify_attestation(&obj, &cd, &expect()).is_err());
    }

    #[test]
    fn attestation_rejects_wrong_challenge_origin_and_type() {
        let (_sk, cose) = es256_keypair();
        let auth = auth_data(0x45, 0, Some((b"cred-4", &cose)));
        let obj = attestation("none", &auth, empty_map());
        assert!(verify_attestation(
            &obj,
            &client_data("webauthn.create", "other", ORIGIN),
            &expect()
        )
        .is_err());
        assert!(verify_attestation(
            &obj,
            &client_data("webauthn.create", CHALLENGE, "https://evil.example.com"),
            &expect()
        )
        .is_err());
        assert!(verify_attestation(
            &obj,
            &client_data("webauthn.get", CHALLENGE, ORIGIN),
            &expect()
        )
        .is_err());
    }

    #[test]
    fn client_data_requires_a_json_object() {
        let list = format!(r#"["webauthn.get","{CHALLENGE}","{ORIGIN}",false]"#);
        assert!(verify_client_data(list.as_bytes(), "webauthn.get", &expect()).is_err());
    }

    #[test]
    fn attestation_rejects_weak_ed25519_keys() {
        let mut weak_key = [0; 32];
        weak_key[0] = 1;
        let mut cose = vec![0xa4, 1, 1, 3, 0x27, 0x20, 6, 0x21];
        enc_bytes(&weak_key, &mut cose);
        let auth = auth_data(0x45, 0, Some((b"cred-weak", &cose)));
        let obj = attestation("none", &auth, empty_map());
        let client_data = client_data("webauthn.create", CHALLENGE, ORIGIN);
        assert_eq!(
            verify_attestation(&obj, &client_data, &expect()),
            Err(WebAuthnError::Invalid)
        );
    }

    #[test]
    fn assertion_verifies_and_advances_count() {
        let (sk, cose) = es256_keypair();
        let auth = auth_data(0x05, 41, None);
        let cd = client_data("webauthn.get", CHALLENGE, ORIGIN);
        let sig: EsSignature = sk.sign(&signed_message(&auth, &cd));
        let new_count =
            verify_assertion(&cose, 40, &auth, &cd, sig.to_der().as_bytes(), &expect()).unwrap();
        assert_eq!(new_count, 41);
    }

    #[test]
    fn assertion_rejects_replayed_counter_and_bad_signature() {
        let (sk, cose) = es256_keypair();
        let auth = auth_data(0x05, 41, None);
        let cd = client_data("webauthn.get", CHALLENGE, ORIGIN);
        let sig: EsSignature = sk.sign(&signed_message(&auth, &cd));
        let der = sig.to_der();
        assert!(verify_assertion(&cose, 41, &auth, &cd, der.as_bytes(), &expect()).is_err());
        let mut bad = der.as_bytes().to_vec();
        let last = bad.len() - 1;
        bad[last] ^= 0x01;
        assert!(verify_assertion(&cose, 40, &auth, &cd, &bad, &expect()).is_err());
        let auth0 = auth_data(0x05, 0, None);
        let sig0: EsSignature = sk.sign(&signed_message(&auth0, &cd));
        assert_eq!(
            verify_assertion(&cose, 0, &auth0, &cd, sig0.to_der().as_bytes(), &expect()).unwrap(),
            0
        );
    }

    #[test]
    fn assertion_rejects_wrong_rp_and_missing_user_presence() {
        let (sk, cose) = es256_keypair();
        let cd = client_data("webauthn.get", CHALLENGE, ORIGIN);
        let auth = auth_data(0x00, 5, None);
        let sig: EsSignature = sk.sign(&signed_message(&auth, &cd));
        assert!(
            verify_assertion(&cose, 0, &auth, &cd, sig.to_der().as_bytes(), &expect()).is_err()
        );
        let auth = auth_data(0x04, 5, None);
        let sig: EsSignature = sk.sign(&signed_message(&auth, &cd));
        assert!(
            verify_assertion(&cose, 0, &auth, &cd, sig.to_der().as_bytes(), &expect()).is_err()
        );
        let mut auth = Vec::new();
        auth.extend_from_slice(&Sha256::digest(b"other.example.com"));
        auth.push(0x05);
        auth.extend_from_slice(&5u32.to_be_bytes());
        let sig: EsSignature = sk.sign(&signed_message(&auth, &cd));
        assert!(
            verify_assertion(&cose, 0, &auth, &cd, sig.to_der().as_bytes(), &expect()).is_err()
        );
    }

    #[test]
    fn assertion_requires_user_verification() {
        let (sk, cose) = es256_keypair();
        let cd = client_data("webauthn.get", CHALLENGE, ORIGIN);
        let up_only = auth_data(0x01, 41, None);
        let sig: EsSignature = sk.sign(&signed_message(&up_only, &cd));
        assert_eq!(
            verify_assertion(&cose, 40, &up_only, &cd, sig.to_der().as_bytes(), &expect()),
            Err(WebAuthnError::Invalid)
        );
        let up_uv = auth_data(0x05, 41, None);
        let sig: EsSignature = sk.sign(&signed_message(&up_uv, &cd));
        assert_eq!(
            verify_assertion(&cose, 40, &up_uv, &cd, sig.to_der().as_bytes(), &expect()),
            Ok(41)
        );
    }

    #[test]
    fn attestation_requires_user_verification() {
        let (_sk, cose) = es256_keypair();
        let cd = client_data("webauthn.create", CHALLENGE, ORIGIN);
        let up_only = auth_data(0x41, 0, Some((b"cred-uv-0", &cose)));
        let obj = attestation("none", &up_only, empty_map());
        assert_eq!(
            verify_attestation(&obj, &cd, &expect()).map(|c| c.cred_id),
            Err(WebAuthnError::Invalid)
        );
        let up_uv = auth_data(0x45, 0, Some((b"cred-uv-1", &cose)));
        let obj = attestation("none", &up_uv, empty_map());
        assert_eq!(
            verify_attestation(&obj, &cd, &expect()).map(|c| c.cred_id),
            Ok(b"cred-uv-1".to_vec())
        );
    }

    #[test]
    fn eddsa_assertion_verifies() {
        use ed25519_dalek::Signer;
        let signing = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
        let vk = signing.verifying_key();
        let mut cose = Vec::new();
        enc_map_header(4, &mut cose);
        enc_int(1, &mut cose);
        enc_int(1, &mut cose);
        enc_int(3, &mut cose);
        enc_int(-8, &mut cose);
        enc_int(-1, &mut cose);
        enc_int(6, &mut cose);
        enc_int(-2, &mut cose);
        enc_bytes(vk.as_bytes(), &mut cose);
        let auth = auth_data(0x05, 1, None);
        let cd = client_data("webauthn.get", CHALLENGE, ORIGIN);
        let sig = signing.sign(&signed_message(&auth, &cd));
        assert_eq!(
            verify_assertion(&cose, 0, &auth, &cd, &sig.to_bytes(), &expect()).unwrap(),
            1
        );
    }

    #[test]
    fn malformed_inputs_reject_without_panic() {
        let cd = client_data("webauthn.get", CHALLENGE, ORIGIN);
        for junk in [&b""[..], b"\xff\xff\xff", b"\xbf", b"\xa1\x61a"] {
            assert!(verify_attestation(junk, &cd, &expect()).is_err());
            assert!(verify_assertion(junk, 0, junk, &cd, junk, &expect()).is_err());
        }
        assert!(verify_assertion(b"\xa0", 0, &[0u8; 37], b"not json", b"sig", &expect()).is_err());
    }

    #[test]
    fn cbor_rejects_duplicate_keys_trailing_bytes_and_floats() {
        assert!(cbor_parse(&[0xa2, 0x01, 0x01, 0x02, 0x02]).is_ok());
        assert_eq!(cbor_parse(&[0x01]), Ok(Cbor::Int(1)));
        assert_eq!(cbor_parse(&[0xf5]), Ok(Cbor::Simple(21)));
        let cases: [(&str, &[u8]); 6] = [
            ("duplicate int key", &[0xa2, 0x01, 0x01, 0x01, 0x02]),
            (
                "duplicate text key",
                &[0xa2, 0x61, 0x61, 0x01, 0x61, 0x61, 0x02],
            ),
            ("trailing byte", &[0x01, 0x00]),
            ("half float", &[0xf9, 0x00, 0x00]),
            ("single float", &[0xfa, 0x3f, 0x80, 0x00, 0x00]),
            ("double float", &[0xfb, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0]),
        ];
        for (why, bytes) in cases {
            assert_eq!(cbor_parse(bytes), Err(WebAuthnError::Invalid), "{why}");
        }
    }

    #[test]
    fn auth_data_rejects_bad_credential_id_lengths_and_flag_mismatch() {
        let (_sk, cose) = es256_keypair();
        let cd = client_data("webauthn.create", CHALLENGE, ORIGIN);
        let register = |auth: &[u8]| {
            verify_attestation(&attestation("none", auth, empty_map()), &cd, &expect())
                .map(|c| c.cred_id)
        };
        let max_id = vec![0x11u8; 1024];
        assert_eq!(
            register(&auth_data(0x45, 0, Some((&max_id, &cose)))),
            Ok(max_id)
        );
        for id in [Vec::new(), vec![0x11u8; 1025]] {
            assert_eq!(
                register(&auth_data(0x45, 0, Some((&id, &cose)))),
                Err(WebAuthnError::Invalid),
                "cred id len {}",
                id.len()
            );
        }
        assert_eq!(
            register(&auth_data(0x45, 0, Some((b"cred-x", &[])))),
            Err(WebAuthnError::Invalid)
        );
        assert_eq!(
            register(&auth_data(0x05, 0, None)),
            Err(WebAuthnError::Invalid)
        );
        let (sk, cose) = es256_keypair();
        let cd = client_data("webauthn.get", CHALLENGE, ORIGIN);
        let auth = auth_data(0x45, 41, None);
        let sig: EsSignature = sk.sign(&signed_message(&auth, &cd));
        assert_eq!(
            verify_assertion(&cose, 40, &auth, &cd, sig.to_der().as_bytes(), &expect()),
            Err(WebAuthnError::Invalid)
        );
    }
}
