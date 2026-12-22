use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use nntune_core::original_source::{MAX_CIPHERTEXT_BYTES, MAX_RECORD_BYTES};
use zeroize::{Zeroize, ZeroizeOnDrop};

pub const ENVELOPE_VERSION_V2: u16 = 2;
pub const PAYLOAD_FORMAT_MEDIA_KEY_V1: u16 = 1;
pub const NONCE_LEN: usize = 12;
pub const WRAPPED_DEK_LEN: usize = 48;
pub const DEK_LEN: usize = 32;
pub const KEK_LEN: usize = 32;

const AAD_DOMAIN: &str = "nntune-envelope-v2";
const PURPOSE_DEK: &str = "dek";
const PURPOSE_PAYLOAD: &str = "payload";
const AAD_TABLE: &str = "track_sources";
const AAD_FIELD: &str = "nzb_ref";
const MAX_IDENTITY_BYTES: usize = 1024;
const GCM_TAG_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvelopeError {
    Crypto,
    CorruptStoredData,
    RandomnessUnavailable,
}

impl core::fmt::Display for EnvelopeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            EnvelopeError::Crypto => write!(f, "envelope unavailable"),
            EnvelopeError::CorruptStoredData => write!(f, "corrupt stored envelope"),
            EnvelopeError::RandomnessUnavailable => write!(f, "randomness unavailable"),
        }
    }
}

#[derive(Zeroize, ZeroizeOnDrop)]
struct Dek([u8; DEK_LEN]);

pub struct Envelope {
    pub dek_wrapped_nonce: [u8; NONCE_LEN],
    pub dek_wrapped: Vec<u8>,
    pub payload_nonce: [u8; NONCE_LEN],
    pub ciphertext: Vec<u8>,
}

fn fill_random(buf: &mut [u8]) -> Result<(), EnvelopeError> {
    getrandom::fill(buf).map_err(|_| EnvelopeError::RandomnessUnavailable)
}

fn frame(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn aad_v2(
    purpose: &str,
    user_id: &str,
    row_key: &str,
    envelope_version: u16,
    payload_format: u16,
    kek_version: Option<u32>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(128 + user_id.len() + row_key.len());
    frame(&mut out, AAD_DOMAIN);
    frame(&mut out, purpose);
    frame(&mut out, AAD_TABLE);
    frame(&mut out, AAD_FIELD);
    frame(&mut out, user_id);
    frame(&mut out, row_key);
    out.extend_from_slice(&envelope_version.to_be_bytes());
    out.extend_from_slice(&payload_format.to_be_bytes());
    if let Some(v) = kek_version {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out
}

pub fn seal_media_key(
    kek: &[u8; KEK_LEN],
    kek_version: u32,
    user_id: &str,
    row_key: &str,
    media_key_payload: &[u8],
) -> Result<Envelope, EnvelopeError> {
    if !(1..=MAX_RECORD_BYTES).contains(&media_key_payload.len())
        || user_id.len() > MAX_IDENTITY_BYTES
        || row_key.len() > MAX_IDENTITY_BYTES
    {
        return Err(EnvelopeError::CorruptStoredData);
    }
    let mut dek_bytes = [0u8; DEK_LEN];
    fill_random(&mut dek_bytes)?;
    let dek = Dek(dek_bytes);
    dek_bytes.zeroize();

    let kek_cipher = Aes256Gcm::new_from_slice(kek).map_err(|_| EnvelopeError::Crypto)?;
    let mut wrap_nonce = [0u8; NONCE_LEN];
    fill_random(&mut wrap_nonce)?;
    let dek_wrapped = kek_cipher
        .encrypt(
            &Nonce::from(wrap_nonce),
            Payload {
                msg: &dek.0,
                aad: &aad_v2(
                    PURPOSE_DEK,
                    user_id,
                    row_key,
                    ENVELOPE_VERSION_V2,
                    PAYLOAD_FORMAT_MEDIA_KEY_V1,
                    Some(kek_version),
                ),
            },
        )
        .map_err(|_| EnvelopeError::Crypto)?;

    let dek_cipher = Aes256Gcm::new_from_slice(&dek.0).map_err(|_| EnvelopeError::Crypto)?;
    let mut payload_nonce = [0u8; NONCE_LEN];
    fill_random(&mut payload_nonce)?;
    let ciphertext = dek_cipher
        .encrypt(
            &Nonce::from(payload_nonce),
            Payload {
                msg: media_key_payload,
                aad: &aad_v2(
                    PURPOSE_PAYLOAD,
                    user_id,
                    row_key,
                    ENVELOPE_VERSION_V2,
                    PAYLOAD_FORMAT_MEDIA_KEY_V1,
                    None,
                ),
            },
        )
        .map_err(|_| EnvelopeError::Crypto)?;

    Ok(Envelope {
        dek_wrapped_nonce: wrap_nonce,
        dek_wrapped,
        payload_nonce,
        ciphertext,
    })
}

pub fn open_media_key(
    kek: &[u8; KEK_LEN],
    user_id: &str,
    row_key: &str,
    envelope_version: u16,
    payload_format: u16,
    kek_version: u32,
    envelope: &Envelope,
) -> Result<Vec<u8>, EnvelopeError> {
    if envelope_version != ENVELOPE_VERSION_V2 || payload_format != PAYLOAD_FORMAT_MEDIA_KEY_V1 {
        return Err(EnvelopeError::Crypto);
    }
    if envelope.dek_wrapped.len() != WRAPPED_DEK_LEN
        || !(GCM_TAG_LEN + 1..=MAX_CIPHERTEXT_BYTES).contains(&envelope.ciphertext.len())
        || user_id.len() > MAX_IDENTITY_BYTES
        || row_key.len() > MAX_IDENTITY_BYTES
    {
        return Err(EnvelopeError::CorruptStoredData);
    }
    let kek_cipher = Aes256Gcm::new_from_slice(kek).map_err(|_| EnvelopeError::Crypto)?;
    let mut dek_bytes = kek_cipher
        .decrypt(
            &Nonce::from(envelope.dek_wrapped_nonce),
            Payload {
                msg: &envelope.dek_wrapped,
                aad: &aad_v2(
                    PURPOSE_DEK,
                    user_id,
                    row_key,
                    envelope_version,
                    payload_format,
                    Some(kek_version),
                ),
            },
        )
        .map_err(|_| EnvelopeError::Crypto)?;
    if dek_bytes.len() != DEK_LEN {
        dek_bytes.zeroize();
        return Err(EnvelopeError::Crypto);
    }
    let mut arr = [0u8; DEK_LEN];
    arr.copy_from_slice(&dek_bytes);
    dek_bytes.zeroize();
    let dek = Dek(arr);

    let dek_cipher = Aes256Gcm::new_from_slice(&dek.0).map_err(|_| EnvelopeError::Crypto)?;
    dek_cipher
        .decrypt(
            &Nonce::from(envelope.payload_nonce),
            Payload {
                msg: &envelope.ciphertext,
                aad: &aad_v2(
                    PURPOSE_PAYLOAD,
                    user_id,
                    row_key,
                    envelope_version,
                    payload_format,
                    None,
                ),
            },
        )
        .map_err(|_| EnvelopeError::Crypto)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_kek(fill: u8) -> [u8; KEK_LEN] {
        [fill; KEK_LEN]
    }

    #[test]
    fn round_trip() {
        let env = seal_media_key(
            &test_kek(0x11),
            7,
            "drill-user",
            "drill-user:track-1",
            b"media-key-payload",
        )
        .expect("seal");
        assert_eq!(env.dek_wrapped.len(), WRAPPED_DEK_LEN);
        let pt = open_media_key(
            &test_kek(0x11),
            "drill-user",
            "drill-user:track-1",
            ENVELOPE_VERSION_V2,
            PAYLOAD_FORMAT_MEDIA_KEY_V1,
            7,
            &env,
        )
        .expect("open");
        assert_eq!(pt, b"media-key-payload");
    }

    #[test]
    fn wrong_kek_fails_closed() {
        let env = seal_media_key(&test_kek(0x11), 7, "drill-user", "drill-user:track-1", b"x")
            .expect("seal");
        assert_eq!(
            open_media_key(
                &test_kek(0x22),
                "drill-user",
                "drill-user:track-1",
                ENVELOPE_VERSION_V2,
                PAYLOAD_FORMAT_MEDIA_KEY_V1,
                7,
                &env
            ),
            Err(EnvelopeError::Crypto)
        );
    }

    #[test]
    fn wrong_row_fails_closed() {
        let env = seal_media_key(&test_kek(0x11), 7, "drill-user", "drill-user:track-1", b"x")
            .expect("seal");
        assert_eq!(
            open_media_key(
                &test_kek(0x11),
                "drill-user",
                "drill-user:track-2",
                ENVELOPE_VERSION_V2,
                PAYLOAD_FORMAT_MEDIA_KEY_V1,
                7,
                &env
            ),
            Err(EnvelopeError::Crypto)
        );
    }

    #[test]
    fn bad_wrapped_len_is_corrupt_not_crypto() {
        let mut env = seal_media_key(&test_kek(0x11), 7, "u", "u:t", b"x").expect("seal");
        env.dek_wrapped.pop();
        assert_eq!(
            open_media_key(
                &test_kek(0x11),
                "u",
                "u:t",
                ENVELOPE_VERSION_V2,
                PAYLOAD_FORMAT_MEDIA_KEY_V1,
                7,
                &env
            ),
            Err(EnvelopeError::CorruptStoredData)
        );
    }

    #[test]
    fn authenticated_unknown_versions_are_refused() {
        let (kek, dek, nonce) = (test_kek(0x11), test_kek(0x22), [0; NONCE_LEN]);
        let refused = Err(EnvelopeError::Crypto);
        for (version, format, expected) in [(2, 1, Ok(true)), (3, 1, refused), (2, 2, refused)] {
            let seal = |key: &[u8], purpose, kek_version, msg: &[u8]| {
                let aad = aad_v2(purpose, "u", "u:t", version, format, kek_version);
                Aes256Gcm::new_from_slice(key)
                    .unwrap()
                    .encrypt(&Nonce::from(nonce), Payload { msg, aad: &aad })
                    .unwrap()
            };
            let env = Envelope {
                dek_wrapped_nonce: nonce,
                dek_wrapped: seal(&kek, PURPOSE_DEK, Some(7), &dek),
                payload_nonce: nonce,
                ciphertext: seal(&dek, PURPOSE_PAYLOAD, None, b"synthetic"),
            };
            let opened = open_media_key(&kek, "u", "u:t", version, format, 7, &env);
            assert_eq!(opened.map(|bytes| bytes == b"synthetic"), expected);
        }
    }

    #[test]
    fn envelope_bounds_and_authentication() {
        let kek = test_kek(0x11);
        let mut env = seal_media_key(&kek, 7, "u", "u:t", b"synthetic").unwrap();
        let open =
            |env: &Envelope, key_version| open_media_key(&kek, "u", "u:t", 2, 1, key_version, env);
        assert_eq!(open(&env, 8), Err(EnvelopeError::Crypto));
        env.dek_wrapped[0] ^= 1;
        assert_eq!(open(&env, 7), Err(EnvelopeError::Crypto));
        env.dek_wrapped[0] ^= 1;
        env.ciphertext[0] ^= 1;
        assert_eq!(open(&env, 7), Err(EnvelopeError::Crypto));
        env.ciphertext[0] ^= 1;
        env.ciphertext.pop();
        assert_eq!(open(&env, 7), Err(EnvelopeError::Crypto));
        env.ciphertext.truncate(GCM_TAG_LEN);
        assert_eq!(open(&env, 7), Err(EnvelopeError::CorruptStoredData));
        env.ciphertext.resize(MAX_CIPHERTEXT_BYTES + 1, 0);
        assert_eq!(open(&env, 7), Err(EnvelopeError::CorruptStoredData));

        let identity = "x".repeat(MAX_IDENTITY_BYTES + 1);
        for (owner, payload) in [
            ("u", env.ciphertext.as_slice()),
            (identity.as_str(), b"x"),
            ("u", b""),
        ] {
            assert!(matches!(
                seal_media_key(&kek, 7, owner, "u:t", payload),
                Err(EnvelopeError::CorruptStoredData)
            ));
        }
        let env = seal_media_key(&kek, 7, "u", "u:t", b"synthetic").unwrap();
        assert_eq!(
            open_media_key(&kek, "u", &identity, 2, 1, 7, &env),
            Err(EnvelopeError::CorruptStoredData)
        );
    }

    #[test]
    fn aad_matches_production_construction() {
        let aad = aad_v2(PURPOSE_DEK, "u", "u:t", 2, 1, Some(7));
        let mut want = Vec::new();
        for s in [
            "nntune-envelope-v2",
            "dek",
            "track_sources",
            "nzb_ref",
            "u",
            "u:t",
        ] {
            want.extend_from_slice(&(s.len() as u32).to_be_bytes());
            want.extend_from_slice(s.as_bytes());
        }
        want.extend_from_slice(&2u16.to_be_bytes());
        want.extend_from_slice(&1u16.to_be_bytes());
        want.extend_from_slice(&7u32.to_be_bytes());
        assert_eq!(aad, want);

        let mut want_payload = Vec::new();
        for s in [
            "nntune-envelope-v2",
            "payload",
            "track_sources",
            "nzb_ref",
            "u",
            "u:t",
        ] {
            want_payload.extend_from_slice(&(s.len() as u32).to_be_bytes());
            want_payload.extend_from_slice(s.as_bytes());
        }
        want_payload.extend_from_slice(&2u16.to_be_bytes());
        want_payload.extend_from_slice(&1u16.to_be_bytes());
        let payload = aad_v2(PURPOSE_PAYLOAD, "u", "u:t", 2, 1, None);
        assert_eq!(payload, want_payload);
    }
}
