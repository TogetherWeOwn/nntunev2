use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::vault::VaultError;

pub const ADMIN_INGEST_BODY_LIMIT_BYTES: usize = 8 * 1024 * 1024;
pub const ADMIN_MAX_FILES: usize = 1024;
pub const ADMIN_MAX_SEGMENTS_PER_FILE: usize = 4096;
pub const ADMIN_MAX_TOTAL_SEGMENTS: usize = 60_000;
pub const ADMIN_MAX_DECLARED_BYTES: i64 = 64 << 30;

pub const INGEST_UPLOAD_AUDIT_ACTION: &str = "ingest.uploaded";

pub const ENVELOPE_VERSION: i16 = 2;

pub const PAYLOAD_FORMAT_RAW_NZB_V1: i16 = 1;

pub const NONCE_LEN: usize = 12;
const GCM_TAG_LEN: usize = 16;
pub const WRAPPED_DEK_LEN: usize = 32 + GCM_TAG_LEN;

const AAD_DOMAIN: &str = "nntune-envelope-v2";
const AAD_TABLE: &str = "ingest_originals";
const AAD_FIELD: &str = "nzb_body";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureReason {
    Empty,
    Malformed,
    NotNzb,
    TooLarge,
    TooManyFiles,
    TooManySegments,
    DeclaredBytesOverCap,
}

impl FailureReason {
    pub fn as_str(self) -> &'static str {
        match self {
            FailureReason::Empty => "empty",
            FailureReason::Malformed => "malformed",
            FailureReason::NotNzb => "not_nzb",
            FailureReason::TooLarge => "too_large",
            FailureReason::TooManyFiles => "too_many_files",
            FailureReason::TooManySegments => "too_many_segments",
            FailureReason::DeclaredBytesOverCap => "declared_bytes_over_cap",
        }
    }

    pub fn parse(raw: &str) -> Option<FailureReason> {
        match raw {
            "empty" => Some(FailureReason::Empty),
            "malformed" => Some(FailureReason::Malformed),
            "not_nzb" => Some(FailureReason::NotNzb),
            "too_large" => Some(FailureReason::TooLarge),
            "too_many_files" => Some(FailureReason::TooManyFiles),
            "too_many_segments" => Some(FailureReason::TooManySegments),
            "declared_bytes_over_cap" => Some(FailureReason::DeclaredBytesOverCap),
            _ => None,
        }
    }

    pub fn http_status(self) -> u16 {
        match self {
            FailureReason::Empty | FailureReason::Malformed | FailureReason::NotNzb => 400,
            FailureReason::TooLarge
            | FailureReason::TooManyFiles
            | FailureReason::TooManySegments
            | FailureReason::DeclaredBytesOverCap => 413,
        }
    }

    pub fn wire_code(self) -> &'static str {
        match self.http_status() {
            400 => "invalid_request",
            _ => "payload_too_large",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedNzb {
    pub file_count: u64,
    pub segment_count: u64,
    pub declared_bytes: u64,
}

pub fn classify_upload(body: &[u8]) -> Result<ValidatedNzb, FailureReason> {
    if body.is_empty() {
        return Err(FailureReason::Empty);
    }
    if body.len() > ADMIN_INGEST_BODY_LIMIT_BYTES {
        return Err(FailureReason::TooLarge);
    }
    let head = &body[..body.len().min(1024)];
    let head_has_nzb = head.windows(4).any(|w| w == b"<nzb");
    let head_has_xml = head.windows(5).any(|w| w == b"<?xml");
    if !(head_has_nzb || (head_has_xml && body.windows(4).any(|w| w == b"<nzb"))) {
        return Err(FailureReason::NotNzb);
    }
    let limits = nntune_core::nzb::Limits {
        files: ADMIN_MAX_FILES,
        segments_per_file: ADMIN_MAX_SEGMENTS_PER_FILE,
        encoded_bytes: ADMIN_MAX_DECLARED_BYTES,
        document_bytes: ADMIN_INGEST_BODY_LIMIT_BYTES as u64,
    };
    let parser = nntune_core::nzb::Parser::new(limits).map_err(|_| FailureReason::Malformed)?;
    let document = parser.parse(body).map_err(|e| match e {
        nntune_core::Error::Bounds { bound, .. } => match bound {
            "document bytes" => FailureReason::TooLarge,
            "file count" => FailureReason::TooManyFiles,
            "segments in file" => FailureReason::TooManySegments,
            "declared encoded bytes" | "encoded bytes in one segment" => {
                FailureReason::DeclaredBytesOverCap
            }
            _ => FailureReason::Malformed,
        },
        _ => FailureReason::Malformed,
    })?;
    let file_count = document.files.len() as u64;
    let mut segment_count: u64 = 0;
    for file in &document.files {
        segment_count = segment_count.saturating_add(file.segments.len() as u64);
    }
    if segment_count > ADMIN_MAX_TOTAL_SEGMENTS as u64 {
        return Err(FailureReason::TooManySegments);
    }
    Ok(ValidatedNzb {
        file_count,
        segment_count,
        declared_bytes: document.encoded_bytes.max(0) as u64,
    })
}

pub fn content_sha256_hex(body: &[u8]) -> String {
    digest_hex(&Sha256::digest(body))
}

fn digest_hex(digest: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn derive_job_id(body: &[u8]) -> String {
    job_id_from_digest(&Sha256::digest(body))
}

fn job_id_from_digest(digest: &[u8]) -> String {
    format!("adm_{}", crate::b64::encode(digest))
}

fn matches_content_identity(body: &[u8], content_hash: &str, job_id: &str) -> bool {
    let digest = Sha256::digest(body);
    digest_hex(&digest) == content_hash && job_id_from_digest(&digest) == job_id
}

pub fn idempotency_key(content_hex: &str) -> String {
    format!("admin:{content_hex}")
}

#[derive(Zeroize, ZeroizeOnDrop)]
struct Dek([u8; 32]);

#[derive(Clone)]
pub struct IngestOriginalEnvelope {
    pub dek_wrapped_nonce: [u8; NONCE_LEN],
    pub dek_wrapped: Vec<u8>,
    pub payload_nonce: [u8; NONCE_LEN],
    pub ciphertext: Vec<u8>,
}

fn frame(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn aad_v2(
    purpose: &str,
    content_sha256_hex: &str,
    job_id: &str,
    envelope_version: u16,
    payload_format: u16,
    kek_version: Option<u32>,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(128 + content_sha256_hex.len() + job_id.len());
    frame(&mut out, AAD_DOMAIN);
    frame(&mut out, purpose);
    frame(&mut out, AAD_TABLE);
    frame(&mut out, AAD_FIELD);
    frame(&mut out, content_sha256_hex);
    frame(&mut out, job_id);
    out.extend_from_slice(&envelope_version.to_be_bytes());
    out.extend_from_slice(&payload_format.to_be_bytes());
    if let Some(v) = kek_version {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out
}

pub fn encrypt_ingest_original(
    kek: &[u8; 32],
    kek_version: u32,
    content_sha256_hex: &str,
    job_id: &str,
    plaintext: &[u8],
) -> Result<IngestOriginalEnvelope, VaultError> {
    if !(1..=ADMIN_INGEST_BODY_LIMIT_BYTES).contains(&plaintext.len())
        || !matches_content_identity(plaintext, content_sha256_hex, job_id)
    {
        return Err(VaultError::Invalid);
    }
    let mut dek_bytes = crate::random::secure_random_bytes::<32>()?;
    let dek = Dek(dek_bytes);
    // `Dek(dek_bytes)` copies the array: clear the source buffer so
    // the DEK lives only in the zeroizing holder (mirrors `vault.rs`).
    dek_bytes.zeroize();

    let kek_cipher = Aes256Gcm::new_from_slice(kek).map_err(|_| VaultError::Crypto)?;
    let wrap_nonce = crate::random::secure_random_bytes::<NONCE_LEN>()?;
    let dek_wrapped = kek_cipher
        .encrypt(
            &Nonce::from(wrap_nonce),
            Payload {
                msg: &dek.0,
                aad: &aad_v2(
                    "dek",
                    content_sha256_hex,
                    job_id,
                    ENVELOPE_VERSION as u16,
                    PAYLOAD_FORMAT_RAW_NZB_V1 as u16,
                    Some(kek_version),
                ),
            },
        )
        .map_err(|_| VaultError::Crypto)?;

    let dek_cipher = Aes256Gcm::new_from_slice(&dek.0).map_err(|_| VaultError::Crypto)?;
    let payload_nonce = crate::random::secure_random_bytes::<NONCE_LEN>()?;
    let ciphertext = dek_cipher
        .encrypt(
            &Nonce::from(payload_nonce),
            Payload {
                msg: plaintext,
                aad: &aad_v2(
                    "payload",
                    content_sha256_hex,
                    job_id,
                    ENVELOPE_VERSION as u16,
                    PAYLOAD_FORMAT_RAW_NZB_V1 as u16,
                    None,
                ),
            },
        )
        .map_err(|_| VaultError::Crypto)?;

    Ok(IngestOriginalEnvelope {
        dek_wrapped_nonce: wrap_nonce,
        dek_wrapped,
        payload_nonce,
        ciphertext,
    })
}

pub fn decrypt_ingest_original(
    kek: &[u8; 32],
    content_sha256_hex: &str,
    job_id: &str,
    envelope_version: i16,
    payload_format: i16,
    kek_version: u32,
    envelope: &IngestOriginalEnvelope,
) -> Result<Vec<u8>, VaultError> {
    if envelope_version != ENVELOPE_VERSION
        || payload_format != PAYLOAD_FORMAT_RAW_NZB_V1
        || envelope.dek_wrapped.len() != WRAPPED_DEK_LEN
        || !(GCM_TAG_LEN + 1..=ADMIN_INGEST_BODY_LIMIT_BYTES + GCM_TAG_LEN)
            .contains(&envelope.ciphertext.len())
    {
        return Err(VaultError::CorruptStoredData);
    }
    let kek_cipher = Aes256Gcm::new_from_slice(kek).map_err(|_| VaultError::Crypto)?;
    let mut dek_bytes = kek_cipher
        .decrypt(
            &Nonce::from(envelope.dek_wrapped_nonce),
            Payload {
                msg: &envelope.dek_wrapped,
                aad: &aad_v2(
                    "dek",
                    content_sha256_hex,
                    job_id,
                    ENVELOPE_VERSION as u16,
                    PAYLOAD_FORMAT_RAW_NZB_V1 as u16,
                    Some(kek_version),
                ),
            },
        )
        .map_err(|_| VaultError::Crypto)?;
    let dek_array: [u8; 32] = dek_bytes
        .as_slice()
        .try_into()
        .map_err(|_| VaultError::Crypto)?;
    dek_bytes.zeroize();
    let dek = Dek(dek_array);
    let dek_cipher = Aes256Gcm::new_from_slice(&dek.0).map_err(|_| VaultError::Crypto)?;
    let plaintext = dek_cipher
        .decrypt(
            &Nonce::from(envelope.payload_nonce),
            Payload {
                msg: &envelope.ciphertext,
                aad: &aad_v2(
                    "payload",
                    content_sha256_hex,
                    job_id,
                    ENVELOPE_VERSION as u16,
                    PAYLOAD_FORMAT_RAW_NZB_V1 as u16,
                    None,
                ),
            },
        )
        .map_err(|_| VaultError::Crypto)?;
    if !matches_content_identity(&plaintext, content_sha256_hex, job_id) {
        return Err(VaultError::CorruptStoredData);
    }
    Ok(plaintext)
}

pub struct AdminIngestAttempt {
    pub actor_user_id: String,
    pub job_id: String,
    pub idempotency_key: String,
    pub content_sha256_hex: String,
    pub nzb_bytes: u64,
    pub file_count: Option<u64>,
    pub segment_count: Option<u64>,
    pub failure: Option<FailureReason>,
    pub original: Option<IngestOriginalEnvelope>,
    pub kek_version: u32,
    pub source_ip: String,
    pub now: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAdminIngestJob {
    pub job_id: String,
    pub db_status: String,
    pub accepted_at: u64,
    pub nzb_bytes: u64,
    pub file_count: Option<u64>,
    pub segment_count: Option<u64>,
    pub failure_reason: Option<String>,
    pub has_original: bool,
    pub uploader_user_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminIngestUploadOutcome {
    Stored {
        job: StoredAdminIngestJob,
        deduplicated: bool,
    },
    ActorNotAdmin,
    AccountDeleting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminIngestDeleteOutcome {
    Deleted,
    Missing,
    ActorNotAdmin,
}

pub fn view_status(db_status: &str) -> Option<&'static str> {
    match db_status {
        "queued" => Some("accepted"),
        "failed" => Some("failed"),
        _ => None,
    }
}

pub fn parse_status_filter(raw: Option<&str>) -> Option<Option<&'static str>> {
    match raw {
        None => Some(None),
        Some("accepted") => Some(Some("accepted")),
        Some("failed") => Some(Some("failed")),
        Some(_) => None,
    }
}

pub const LIST_DEFAULT_LIMIT: u64 = 50;
pub const LIST_MAX_LIMIT: u64 = 100;

pub fn parse_list_window(limit_raw: Option<&str>, offset_raw: Option<&str>) -> (u64, u64) {
    let limit = limit_raw
        .and_then(|raw| raw.parse::<u64>().ok())
        .filter(|limit| *limit >= 1)
        .map(|limit| limit.min(LIST_MAX_LIMIT))
        .unwrap_or(LIST_DEFAULT_LIMIT);
    let offset = offset_raw
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(0)
        .min(i64::MAX as u64);
    (limit, offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn minimal_nzb() -> Vec<u8> {
        b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n<head><meta type=\"title\">syntheticfixture</meta></head>\n<file poster=\"poster@example.invalid\" date=\"1700000000\" subject=\"&quot;synthetic.part1.rar&quot; yEnc (1/2)\">\n<groups><group>alt.binaries.synthetic</group></groups>\n<segments>\n<segment bytes=\"100\" number=\"1\">mid-one-part-0001@example.invalid</segment>\n<segment bytes=\"200\" number=\"2\">mid-one-part-0002@example.invalid</segment>\n</segments>\n</file>\n</nzb>\n".to_vec()
    }

    #[test]
    fn failure_vocabulary_round_trips_and_maps_status_and_code() {
        for (word, status, code) in [
            ("empty", 400, "invalid_request"),
            ("malformed", 400, "invalid_request"),
            ("not_nzb", 400, "invalid_request"),
            ("too_large", 413, "payload_too_large"),
            ("too_many_files", 413, "payload_too_large"),
            ("too_many_segments", 413, "payload_too_large"),
            ("declared_bytes_over_cap", 413, "payload_too_large"),
        ] {
            let reason = FailureReason::parse(word).expect("vocabulary parses");
            assert_eq!(reason.as_str(), word);
            assert_eq!(reason.http_status(), status);
            assert_eq!(reason.wire_code(), code);
        }
        assert_eq!(FailureReason::parse("Empty"), None);
        assert_eq!(FailureReason::parse(" empty"), None);
        assert_eq!(FailureReason::parse(""), None);
        assert_eq!(FailureReason::parse("too large"), None);
    }

    #[test]
    fn classify_accepts_a_minimal_document_with_counts() {
        let body = minimal_nzb();
        let valid = classify_upload(&body).expect("minimal NZB validates");
        assert_eq!(valid.file_count, 1);
        assert_eq!(valid.segment_count, 2);
        assert_eq!(valid.declared_bytes, 300);
    }

    #[test]
    fn classify_rejects_empty_oversize_and_non_nzb_before_parsing() {
        assert_eq!(classify_upload(&[]), Err(FailureReason::Empty));
        let oversize = vec![b'a'; ADMIN_INGEST_BODY_LIMIT_BYTES + 1];
        assert_eq!(classify_upload(&oversize), Err(FailureReason::TooLarge));
        assert_eq!(
            classify_upload(b"{\"not\": \"nzb\"}"),
            Err(FailureReason::NotNzb)
        );
        assert_eq!(
            classify_upload(b"<?xml version=\"1.0\"?><feed><entry/></feed>"),
            Err(FailureReason::NotNzb)
        );
    }

    #[test]
    fn classify_maps_truncated_nzb_to_malformed_without_detail() {
        let mut body = minimal_nzb();
        body.truncate(body.len() / 2);
        assert_eq!(classify_upload(&body), Err(FailureReason::Malformed));
    }

    #[test]
    fn job_identity_is_content_derived_and_alphabet_safe() {
        let a = minimal_nzb();
        let mut b = minimal_nzb();
        b.push(b'\n');
        let id_a = derive_job_id(&a);
        assert_eq!(id_a, derive_job_id(&a));
        assert_ne!(id_a, derive_job_id(&b));
        assert!(id_a.starts_with("adm_"));
        assert_eq!(id_a.len(), 47);
        assert!(id_a
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'));
        let hex = content_sha256_hex(&a);
        assert_eq!(hex.len(), 64);
        assert!(hex
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert!(idempotency_key(&hex).starts_with("admin:"));
    }

    const _: fn() = || {
        trait AmbiguousIfDebug<A> {
            fn marker() {}
        }
        impl<T: ?Sized> AmbiguousIfDebug<()> for T {}
        struct DebugMarker;
        impl<T: ?Sized + std::fmt::Debug> AmbiguousIfDebug<DebugMarker> for T {}
        let _ = <IngestOriginalEnvelope as AmbiguousIfDebug<_>>::marker;
        let _ = <Dek as AmbiguousIfDebug<_>>::marker;
    };

    #[test]
    fn rewrapping_the_dek_leaves_the_payload_openable() {
        let body = minimal_nzb();
        let hex = content_sha256_hex(&body);
        let job_id = derive_job_id(&body);
        let (old_kek, new_kek) = ([7u8; 32], [9u8; 32]);
        let envelope = encrypt_ingest_original(&old_kek, 1, &hex, &job_id, &body).unwrap();
        let version = ENVELOPE_VERSION as u16;
        let format = PAYLOAD_FORMAT_RAW_NZB_V1 as u16;
        let dek_aad =
            |kek_version| aad_v2("dek", &hex, &job_id, version, format, Some(kek_version));
        let nonce = Nonce::from(envelope.dek_wrapped_nonce);
        let dek = Aes256Gcm::new_from_slice(&old_kek)
            .unwrap()
            .decrypt(
                &nonce,
                Payload {
                    msg: &envelope.dek_wrapped,
                    aad: &dek_aad(1),
                },
            )
            .unwrap();
        let rewrapped = IngestOriginalEnvelope {
            dek_wrapped: Aes256Gcm::new_from_slice(&new_kek)
                .unwrap()
                .encrypt(
                    &nonce,
                    Payload {
                        msg: &dek,
                        aad: &dek_aad(2),
                    },
                )
                .unwrap(),
            ..envelope
        };
        let open = decrypt_ingest_original(
            &new_kek,
            &hex,
            &job_id,
            ENVELOPE_VERSION,
            PAYLOAD_FORMAT_RAW_NZB_V1,
            2,
            &rewrapped,
        );
        assert_eq!(open, Ok(body));
    }

    #[test]
    fn list_window_clamps_without_erroring() {
        assert_eq!(parse_list_window(None, None), (50, 0));
        assert_eq!(parse_list_window(Some("10"), Some("5")), (10, 5));
        assert_eq!(parse_list_window(Some("0"), None), (50, 0));
        assert_eq!(parse_list_window(Some("9999"), None), (100, 0));
        assert_eq!(parse_list_window(Some("junk"), Some("junk")), (50, 0));
        assert_eq!(parse_status_filter(None), Some(None));
        assert_eq!(
            parse_status_filter(Some("accepted")),
            Some(Some("accepted"))
        );
        assert_eq!(parse_status_filter(Some("failed")), Some(Some("failed")));
        assert_eq!(parse_status_filter(Some("queued")), None);
        assert_eq!(view_status("queued"), Some("accepted"));
        assert_eq!(view_status("failed"), Some("failed"));
        assert_eq!(view_status("done"), None);
    }

    #[test]
    fn envelope_round_trips_and_tamper_fails_closed() {
        let kek = [7u8; 32];
        let body = minimal_nzb();
        let hex = content_sha256_hex(&body);
        let job_id = derive_job_id(&body);
        let envelope = encrypt_ingest_original(&kek, 1, &hex, &job_id, &body).expect("encrypts");
        assert_eq!(envelope.dek_wrapped.len(), WRAPPED_DEK_LEN);
        let open = decrypt_ingest_original(
            &kek,
            &hex,
            &job_id,
            ENVELOPE_VERSION,
            PAYLOAD_FORMAT_RAW_NZB_V1,
            1,
            &envelope,
        )
        .expect("decrypts");
        assert_eq!(open, body);
        let mut tampered = IngestOriginalEnvelope {
            dek_wrapped_nonce: envelope.dek_wrapped_nonce,
            dek_wrapped: envelope.dek_wrapped.clone(),
            payload_nonce: envelope.payload_nonce,
            ciphertext: envelope.ciphertext.clone(),
        };
        tampered.ciphertext[0] ^= 1;
        assert!(decrypt_ingest_original(
            &kek,
            &hex,
            &job_id,
            ENVELOPE_VERSION,
            PAYLOAD_FORMAT_RAW_NZB_V1,
            1,
            &tampered
        )
        .is_err());
        assert!(decrypt_ingest_original(
            &kek,
            &hex,
            "adm_otheridentity0000000000000000000000000000",
            ENVELOPE_VERSION,
            PAYLOAD_FORMAT_RAW_NZB_V1,
            1,
            &envelope
        )
        .is_err());
        assert!(decrypt_ingest_original(
            &[9u8; 32],
            &hex,
            &job_id,
            ENVELOPE_VERSION,
            PAYLOAD_FORMAT_RAW_NZB_V1,
            1,
            &envelope
        )
        .is_err());
    }

    #[test]
    fn authenticated_original_requires_supported_format_and_matching_content() {
        let body = minimal_nzb();
        let hex = content_sha256_hex(&body);
        let job_id = derive_job_id(&body);
        let kek = [7; 32];
        let dek = [8; 32];
        let wrap_nonce = [1; NONCE_LEN];
        let payload_nonce = [2; NONCE_LEN];
        let version = ENVELOPE_VERSION;
        let format = PAYLOAD_FORMAT_RAW_NZB_V1;
        for (version, format, payload) in [
            (version + 1, format, body.as_slice()),
            (version, format + 1, body.as_slice()),
            (version, format, b"different bytes"),
        ] {
            let seal = |key: &[u8], nonce, msg, purpose, kek_version| {
                Aes256Gcm::new_from_slice(key)
                    .unwrap()
                    .encrypt(
                        &Nonce::from(nonce),
                        Payload {
                            msg,
                            aad: &aad_v2(
                                purpose,
                                &hex,
                                &job_id,
                                version as u16,
                                format as u16,
                                kek_version,
                            ),
                        },
                    )
                    .unwrap()
            };
            let envelope = IngestOriginalEnvelope {
                dek_wrapped_nonce: wrap_nonce,
                dek_wrapped: seal(&kek, wrap_nonce, &dek, "dek", Some(1)),
                payload_nonce,
                ciphertext: seal(&dek, payload_nonce, payload, "payload", None),
            };
            assert_eq!(
                decrypt_ingest_original(&kek, &hex, &job_id, version, format, 1, &envelope),
                Err(VaultError::CorruptStoredData),
            );
        }
    }
}
