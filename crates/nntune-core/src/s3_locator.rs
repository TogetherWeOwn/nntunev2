use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};

use crate::{
    media::ciphertext_size,
    media_envelope::EnvelopeContext,
    s3_kofra::KofraPin,
    s3_r2_preview::R2PreviewPin,
    s3_signing::encode_query_value,
    s3_storage_prefix::{StoragePrefix, PREVIEW_BUCKET},
};

const MAX_LOCATOR_JSON: usize = 8 * 1024;
const MAX_BINDING_BYTES: usize = 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum S3Binding {
    /// The actual returned version ID, never a latest or null version selector.
    VersionId(String),
    /// One opaque, strong entity-tag for a nonversioned object. Not a digest.
    Etag(String),
    /// NNTune content address and observed provider identity, encoded for custody.
    Kofra(String),
    /// NNTune content address and the entity-tag R2 returned, in the preview bucket only.
    R2Preview(String),
}

/// How a bucket pins the objects NNTune stores in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum S3Provider {
    /// The provider returns an immutable version ID for each write.
    Versioned,
    Kofra,
    /// The preview bucket behind a preview's own prefix: R2, with no versions.
    R2Preview,
}

impl S3Provider {
    pub fn of(bucket: &str, storage: &StoragePrefix) -> Self {
        if KofraPin::bucket(bucket) {
            Self::Kofra
        } else if bucket == PREVIEW_BUCKET && !storage.is_identity() {
            Self::R2Preview
        } else {
            Self::Versioned
        }
    }

    /// Objects live at `{logical key}/{content address}` and are never overwritten or deleted.
    pub fn content_addressed(self) -> bool {
        self != Self::Versioned
    }

    /// The pin for a content-addressed object from what storage reported after the write.
    pub fn content_pin(self, address: &str, etag: &str, version: Option<&str>) -> Option<String> {
        match self {
            Self::Versioned => None,
            Self::Kofra => KofraPin::encode(address, etag, version),
            Self::R2Preview => R2PreviewPin::encode(address, etag, version),
        }
    }
}

impl S3Binding {
    /// Hydrate a persisted pin in the context of its independently pinned bucket.
    pub fn from_pin(bucket: &str, pin: String) -> Self {
        if KofraPin::bucket(bucket) && pin.starts_with("kofra:") {
            Self::Kofra(pin)
        } else if bucket == PREVIEW_BUCKET && R2PreviewPin::parse(&pin).is_some() {
            Self::R2Preview(pin)
        } else {
            Self::VersionId(pin)
        }
    }

    pub fn storage_pin(&self) -> Option<&str> {
        match self {
            Self::VersionId(pin) | Self::Kofra(pin) | Self::R2Preview(pin) => Some(pin),
            Self::Etag(_) => None,
        }
    }

    pub fn read_request(&self, logical_key: &str) -> Option<(String, String)> {
        match self {
            Self::VersionId(version)
                if version != "null" && opaque_token(version) && !version.contains(',') =>
            {
                Some((
                    logical_key.into(),
                    format!("versionId={}", encode_query_value(version)),
                ))
            }
            Self::Kofra(pin) => Some(KofraPin::parse(pin)?.request(logical_key)),
            Self::R2Preview(pin) => Some(R2PreviewPin::parse(pin)?.request(logical_key)),
            _ => None,
        }
    }

    /// The entity-tag a read must send as `If-Match`, so storage refuses a changed object.
    pub fn if_match(&self) -> Option<&str> {
        match self {
            Self::R2Preview(pin) => Some(R2PreviewPin::parse(pin)?.etag()),
            _ => None,
        }
    }

    pub fn matches_headers(&self, etag: Option<&str>, version: Option<&str>) -> bool {
        match self {
            Self::VersionId(id) => version == Some(id),
            Self::Kofra(pin) => KofraPin::parse(pin).is_some_and(|pin| pin.matches(etag, version)),
            Self::R2Preview(pin) => {
                R2PreviewPin::parse(pin).is_some_and(|pin| pin.matches(etag, version))
            }
            Self::Etag(_) => false,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct S3Locator {
    bucket: String,
    key: String,
    binding: S3Binding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum S3LocatorError {
    Shape,
    Bucket,
    Key,
    Binding,
}

impl S3Locator {
    /// Validate shape only. The trusted producer must assure version provenance,
    /// configuration ownership and durable key non-reuse.
    pub fn new(bucket: String, key: String, binding: S3Binding) -> Result<Self, S3LocatorError> {
        if !valid_bucket(&bucket) {
            return Err(S3LocatorError::Bucket);
        }
        if !key
            .strip_prefix("media/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(object, generation)| valid_key_id(object) && valid_key_id(generation))
        {
            return Err(S3LocatorError::Key);
        }
        let valid_binding = match &binding {
            // The preview bucket keeps no versions, and a tag alone is never identity.
            _ if bucket == PREVIEW_BUCKET => {
                matches!(&binding, S3Binding::R2Preview(pin) if R2PreviewPin::parse(pin).is_some())
            }
            S3Binding::VersionId(id) => {
                id != "null"
                    && opaque_token(id)
                    && !(KofraPin::bucket(&bucket) && id.starts_with("kofra:"))
            }
            S3Binding::Etag(tag) => tag
                .strip_prefix('"')
                .and_then(|tag| tag.strip_suffix('"'))
                .is_some_and(|tag| opaque_token(tag) && !tag.contains('"')),
            S3Binding::Kofra(pin) => KofraPin::bucket(&bucket) && KofraPin::parse(pin).is_some(),
            S3Binding::R2Preview(_) => false,
        };
        if !valid_binding {
            return Err(S3LocatorError::Binding);
        }
        Ok(Self {
            bucket,
            key,
            binding,
        })
    }

    /// Parse exactly one bounded JSON object; do not accept positional fields,
    /// duplicate fields, alternate bindings or provider configuration overrides.
    pub fn parse(bytes: &[u8]) -> Result<Self, S3LocatorError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            bucket: String,
            key: String,
            binding: S3Binding,
        }
        if bytes.len() > MAX_LOCATOR_JSON || bytes.trim_ascii_start().first() != Some(&b'{') {
            return Err(S3LocatorError::Shape);
        }
        let fields: Fields = serde_json::from_slice(bytes).map_err(|_| S3LocatorError::Shape)?;
        Self::new(fields.bucket, fields.key, fields.binding)
    }

    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn binding(&self) -> &S3Binding {
        &self.binding
    }
}

pub fn valid_bucket(bucket: &str) -> bool {
    let mut labels = bucket.split('.');
    (3..=63).contains(&bucket.len())
        && labels.clone().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        })
        && !(labels.clone().count() == 4
            && labels.all(|label| label.bytes().all(|b| b.is_ascii_digit())))
}

fn opaque_token(token: &str) -> bool {
    (1..=MAX_BINDING_BYTES).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}

fn valid_key_id(id: &str) -> bool {
    id.len() == 32
        && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && id.as_bytes()[12] == b'4'
        && matches!(id.as_bytes()[16], b'8'..=b'9' | b'a'..=b'b')
}

fn context_media_key(identities: &[[u8; 16]; 5]) -> Option<String> {
    if identities
        .iter()
        .any(|id| id[6] >> 4 != 4 || id[8] >> 6 != 2)
    {
        return None;
    }
    let mut key = String::from("media");
    for id in &identities[2..4] {
        key.push('/');
        for byte in id {
            write!(&mut key, "{byte:02x}").ok()?;
        }
    }
    Some(key)
}

/// Trusted media expectations stored alongside, not inside, the locator.
/// Neither these fields nor an ETag authenticate any provider response.
#[derive(Clone, PartialEq, Eq)]
pub struct S3MediaMetadata {
    locator: S3Locator,
    identities: [[u8; 16]; 5],
    plaintext_len: u64,
    ciphertext_len: u64,
    header: [u8; 48],
}

impl fmt::Debug for S3MediaMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3MediaMetadata").finish_non_exhaustive()
    }
}

impl S3MediaMetadata {
    /// Validate the bucket, exact context key and representable ciphertext
    /// size before a provider returns a version. The caller establishes
    /// bucket ownership and authorization independently.
    pub fn matches_target(bucket: &str, key: &str, context: &EnvelopeContext) -> bool {
        let [_, identities @ ..] = &context.identities;
        valid_bucket(bucket)
            && ciphertext_size(context.plaintext_len).is_some()
            && context_media_key(identities).as_deref() == Some(key)
    }

    /// Build from independently trusted context, not a returned tag, length,
    /// or envelope. Full envelope authentication and readback remain separate.
    pub fn from_trusted_context(locator: S3Locator, context: &EnvelopeContext) -> Option<Self> {
        let [_, identities @ ..] = context.identities;
        if context_media_key(&identities).as_deref() != Some(locator.key()) {
            return None;
        }
        Some(Self {
            locator,
            identities,
            plaintext_len: context.plaintext_len,
            ciphertext_len: ciphertext_size(context.plaintext_len)?,
            header: context.header,
        })
    }

    pub fn locator(&self) -> &S3Locator {
        &self.locator
    }

    pub fn plaintext_len(&self) -> u64 {
        self.plaintext_len
    }

    pub fn ciphertext_len(&self) -> u64 {
        self.ciphertext_len
    }

    /// Compare immutable context only. Root-version changes from authorized
    /// rewraps do not change the association; this check does not authorize one.
    pub fn matches_context(&self, context: &EnvelopeContext) -> bool {
        let [_, identities @ ..] = context.identities;
        self.identities == identities
            && self.plaintext_len == context.plaintext_len
            && self.header == context.header
    }
}
