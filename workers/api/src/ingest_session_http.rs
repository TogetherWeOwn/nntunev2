//! Wire parsing and route admission for staging programmatic ingest.

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de, Deserialize, Deserializer};
use std::{fmt, marker::PhantomData};

use crate::ingest_session_request::Request;

const BASE: &str = "/v1/ingest/sessions";
const MAX_PARTS: u32 = 1639;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Create,
    Status([u8; 16]),
    Abort([u8; 16]),
    Complete([u8; 16]),
    Part([u8; 16], u32),
}

impl Route {
    pub fn claims(path: &str) -> bool {
        path == BASE
            || path
                .strip_prefix(BASE)
                .is_some_and(|tail| tail.starts_with('/'))
    }

    pub fn parse(method: &str, path: &str) -> Option<Self> {
        let tail = path.strip_prefix(BASE)?;
        if tail.is_empty() {
            return (method == "POST").then_some(Self::Create);
        }
        let mut segments = tail.strip_prefix('/')?.split('/');
        let id = uuid(segments.next()?)?;
        match (method, segments.next()) {
            ("GET", None) => Some(Self::Status(id)),
            ("POST", Some("abort")) if segments.next().is_none() => Some(Self::Abort(id)),
            ("POST", Some("complete")) if segments.next().is_none() => Some(Self::Complete(id)),
            ("POST", Some("parts")) => {
                let raw = segments.next()?;
                let number: u32 = raw.parse().ok()?;
                ((1..=MAX_PARTS).contains(&number)
                    && raw == number.to_string()
                    && segments.next().is_none())
                .then_some(Self::Part(id, number))
            }
            _ => None,
        }
    }

    pub const fn body_cap(self) -> usize {
        match self {
            Self::Create => 128 * 1024,
            Self::Complete(_) => 768 * 1024,
            Self::Part(..) => 256,
            Self::Status(_) | Self::Abort(_) => 0,
        }
    }

    pub fn decode(self, body: &[u8]) -> Result<Operation, WireError> {
        if body.len() > self.body_cap() {
            return Err(WireError::TooLarge);
        }
        match self {
            Self::Create => object(body).map(Operation::Create),
            Self::Status(id) => Ok(Operation::Status(id)),
            Self::Abort(id) => Ok(Operation::Abort(id)),
            Self::Complete(id) => object(body).map(|value| Operation::Complete(id, value)),
            Self::Part(id, number) => {
                object::<Part>(body).map(|part| Operation::Part(id, number, part.ciphertext_sha256))
            }
        }
    }
}

/// An absent, misspelled or non-staging flag leaves the route family dormant.
pub fn staging_enabled(stage: Option<&str>, flag: Option<&str>) -> bool {
    stage == Some("staging") && flag == Some("true")
}

pub fn production_enabled(
    stage: Option<&str>,
    origin: Option<&str>,
    bucket: Option<&str>,
    flag: Option<&str>,
) -> bool {
    stage.is_none()
        && origin == Some("https://nntune.com")
        && bucket == Some("nntune-prod")
        && flag == Some("true")
}

/// Logical database and the dedicated logins for one armed environment.
/// Roles are cluster-wide, so production uses its own names and passwords.
#[derive(Debug, PartialEq, Eq)]
pub struct DatabaseTarget {
    pub database: &'static str,
    pub reader: &'static str,
    pub writer: &'static str,
}

pub const STAGING_TARGET: DatabaseTarget = DatabaseTarget {
    database: "nntunev2_staging",
    reader: "nntune_ingest_session_auth",
    writer: "nntune_ingest_session_writer",
};

pub const PRODUCTION_TARGET: DatabaseTarget = DatabaseTarget {
    database: "nntunev2_production",
    reader: "nntune_ingest_session_auth_production",
    writer: "nntune_ingest_session_writer_production",
};

#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
impl DatabaseTarget {
    /// Fulfilment publishes to the catalogue, so its writer is separate
    /// from the public programmatic upload writer in either environment.
    pub(crate) fn fulfilment_writer(&self, bucket: &str) -> Option<&'static str> {
        match (self.database, bucket) {
            ("nntunev2_staging", "nntune-staging") => Some("nntune_fulfilment_ingest"),
            ("nntunev2_production", "nntune-prod") => Some("nntune_fulfilment_ingest_production"),
            _ => None,
        }
    }
}

/// Exactly one armed environment selects a target. A Worker carrying both
/// arm flags is refused, so a mixed configuration opens neither database.
pub fn database_target(
    stage: Option<&str>,
    staging_flag: Option<&str>,
    origin: Option<&str>,
    bucket: Option<&str>,
    production_flag: Option<&str>,
) -> Option<&'static DatabaseTarget> {
    match (staging_flag, production_flag) {
        (Some(_), None) if staging_enabled(stage, staging_flag) => Some(&STAGING_TARGET),
        (None, Some(_)) if production_enabled(stage, origin, bucket, production_flag) => {
            Some(&PRODUCTION_TARGET)
        }
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum WireError {
    Invalid,
    TooLarge,
}

pub enum Operation {
    Create(Source),
    Status([u8; 16]),
    Abort([u8; 16]),
    Complete([u8; 16], Complete),
    Part([u8; 16], u32, [u8; 32]),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    #[serde(deserialize_with = "read_uuid")]
    pub library_id: [u8; 16],
    plaintext_bytes: u64,
    #[serde(deserialize_with = "read_sha256")]
    plaintext_sha256: [u8; 32],
    title: String,
    artist: String,
    #[serde(default, deserialize_with = "read_album")]
    album: Option<String>,
}

impl Source {
    pub fn request(&self) -> Result<Request<'_>, WireError> {
        let request = Request {
            file_bytes: self.plaintext_bytes,
            content_sha256: self.plaintext_sha256,
            title: &self.title,
            artist: &self.artist,
            album: self.album.as_deref(),
        };
        request.fingerprint().map_err(|_| WireError::Invalid)?;
        Ok(request)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Complete {
    #[serde(deserialize_with = "read_object")]
    pub source: Source,
    parts: Vec<Object<Receipt>>,
}

impl Complete {
    pub fn receipts(&self, count: u32) -> Result<impl Iterator<Item = &Receipt>, WireError> {
        if self.parts.len() != count as usize
            || self.parts.iter().enumerate().any(|(i, receipt)| {
                receipt.0.part_number != i as u32 + 1
                    || receipt.0.etag.len() > 128
                    || !receipt
                        .0
                        .etag
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .is_some_and(|tag| {
                            !tag.is_empty()
                                && tag.bytes().all(|b| b.is_ascii_graphic() && b != b'"')
                        })
            })
        {
            return Err(WireError::Invalid);
        }
        Ok(self.parts.iter().map(|receipt| &receipt.0))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub part_number: u32,
    pub etag: String,
    #[serde(deserialize_with = "read_checksum")]
    pub ciphertext_sha256: [u8; 32],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    #[serde(deserialize_with = "read_checksum")]
    ciphertext_sha256: [u8; 32],
}

fn object<'de, T: Deserialize<'de>>(body: &'de [u8]) -> Result<T, WireError> {
    serde_json::from_slice::<Object<T>>(body)
        .map(|value| value.0)
        .map_err(|_| WireError::Invalid)
}

struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        read_object(d).map(Self)
    }
}

fn read_object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    struct MapOnly<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for MapOnly<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a JSON object")
        }

        fn visit_map<M: de::MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(de::value::MapAccessDeserializer::new(map))
        }
    }
    d.deserialize_map(MapOnly(PhantomData))
}

pub fn uuid(raw: &str) -> Option<[u8; 16]> {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 || [8, 13, 18, 23].into_iter().any(|i| bytes[i] != b'-') {
        return None;
    }
    let id = lower_hex::<16>(&raw.replace('-', ""))?;
    (id[6] >> 4 == 4 && id[8] >> 6 == 2).then_some(id)
}

fn lower_hex<const N: usize>(raw: &str) -> Option<[u8; N]> {
    let pairs = raw.as_bytes();
    if pairs.len() != N * 2 || !pairs.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut bytes = [0; N];
    for (out, pair) in bytes.iter_mut().zip(pairs.as_chunks::<2>().0) {
        *out = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(bytes)
}

fn read_uuid<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 16], D::Error> {
    uuid(&String::deserialize(d)?).ok_or_else(|| de::Error::custom("invalid UUID"))
}

fn read_sha256<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
    lower_hex(&String::deserialize(d)?).ok_or_else(|| de::Error::custom("invalid digest"))
}

fn read_album<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

fn read_checksum<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
    let raw = String::deserialize(d)?;
    let invalid = || de::Error::custom("invalid checksum");
    let mut output = [0; 32];
    if raw.len() != 44
        || STANDARD
            .decode_slice(&raw, &mut output)
            .map_err(|_| invalid())?
            != output.len()
    {
        return Err(invalid());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    #[test]
    fn fulfilment_writer_is_pinned_to_the_ingest_environment() {
        use super::{PRODUCTION_TARGET, STAGING_TARGET};

        assert_eq!(
            STAGING_TARGET.fulfilment_writer("nntune-staging"),
            Some("nntune_fulfilment_ingest")
        );
        assert_eq!(
            PRODUCTION_TARGET.fulfilment_writer("nntune-prod"),
            Some("nntune_fulfilment_ingest_production")
        );
        assert_eq!(STAGING_TARGET.fulfilment_writer("nntune-prod"), None);
        assert_eq!(PRODUCTION_TARGET.fulfilment_writer("nntune-staging"), None);
        assert_eq!(STAGING_TARGET.fulfilment_writer("arbitrary-bucket"), None);
    }

    use super::*;

    const ID: &str = "12345678-1234-4123-8123-123456789abc";

    #[test]
    fn selects_only_staging_and_exact_session_routes() {
        assert!(staging_enabled(Some("staging"), Some("true")));
        assert!(!staging_enabled(Some("staging"), None));
        assert!(!staging_enabled(Some("staging"), Some("1")));
        assert!(!staging_enabled(Some("production"), Some("true")));
        assert_eq!(Route::parse("POST", BASE), Some(Route::Create));
        let session = format!("{BASE}/{ID}");
        assert_eq!(Route::parse("GET", &session), uuid(ID).map(Route::Status));
        for tail in ["parts/0", "parts/01", "parts/1640", "parts/1/", "abort/"] {
            assert!(Route::claims(&format!("{session}/{tail}")));
            assert!(Route::parse("POST", &format!("{session}/{tail}")).is_none());
        }
        assert_eq!(
            Route::parse("POST", &format!("{session}/parts/1639")),
            uuid(ID).map(|id| Route::Part(id, 1639))
        );
        assert!(uuid(&ID.to_ascii_uppercase()).is_none());
        assert!(!Route::claims("/v1/ingest/sessions-extra"));
    }

    #[test]
    fn selects_one_database_target_per_armed_environment() {
        let prod = (
            Some("https://nntune.com"),
            Some("nntune-prod"),
            Some("true"),
        );
        assert_eq!(
            database_target(Some("staging"), Some("true"), None, None, None),
            Some(&STAGING_TARGET)
        );
        assert_eq!(
            database_target(None, None, prod.0, prod.1, prod.2),
            Some(&PRODUCTION_TARGET)
        );
        assert_eq!(
            database_target(Some("staging"), Some("true"), prod.0, prod.1, prod.2),
            None
        );
        assert_eq!(
            database_target(None, Some("false"), prod.0, prod.1, prod.2),
            None
        );
        assert_eq!(
            database_target(None, Some("true"), prod.0, prod.1, None),
            None
        );
        assert_eq!(
            database_target(
                None,
                None,
                Some("https://staging.nntune.com"),
                prod.1,
                prod.2
            ),
            None
        );
        assert_eq!(
            database_target(None, None, prod.0, Some("nntune-staging"), prod.2),
            None
        );
        assert_ne!(STAGING_TARGET.reader, PRODUCTION_TARGET.reader);
        assert_ne!(STAGING_TARGET.writer, PRODUCTION_TARGET.writer);
    }

    #[test]
    fn bounded_json_accepts_max_metadata_and_refuses_ambiguous_shapes() {
        let wire = serde_json::json!({
            "library_id": ID, "plaintext_bytes": 1, "plaintext_sha256": "12".repeat(32),
            "title": "\u{1}".repeat(16_383), "artist": "x"
        })
        .to_string();
        assert!(wire.len() > 32 * 1024);
        let Ok(Operation::Create(source)) = Route::Create.decode(wire.as_bytes()) else {
            panic!("invalid maximum metadata request");
        };
        assert!(source.request().is_ok());
        for malformed in [
            format!("[\"{ID}\",1,\"{}\",\"title\",\"artist\"]", "12".repeat(32)),
            format!("{},\"album\":null}}", wire.trim_end_matches('}')),
            format!("{},\"title\":\"duplicate\"}}", wire.trim_end_matches('}')),
            format!("{wire}{{}}"),
        ] {
            assert!(matches!(
                Route::Create.decode(malformed.as_bytes()),
                Err(WireError::Invalid)
            ));
        }
        let session = uuid(ID).unwrap();
        assert!(matches!(
            Route::Abort(session).decode(b"{}"),
            Err(WireError::TooLarge)
        ));
        let digest = [7; 32];
        let body = serde_json::json!({ "ciphertext_sha256": STANDARD.encode(digest) }).to_string();
        assert!(
            matches!(Route::Part(session, 1).decode(body.as_bytes()), Ok(Operation::Part(_, 1, bytes)) if bytes == digest)
        );
        assert!(Route::Part(session, 1)
            .decode(body.replace('=', "").as_bytes())
            .is_err());
    }

    #[test]
    fn completion_receipts_require_exact_order_and_valid_tags() {
        let source = serde_json::json!({
            "library_id": ID, "plaintext_bytes": 5_244_160,
            "plaintext_sha256": "12".repeat(32), "title": "fixture", "artist": "fixture",
        });
        let check = |number, etag: &str, count| {
            let part = |n, tag| {
                serde_json::json!({
                    "part_number": n, "etag": tag, "ciphertext_sha256": STANDARD.encode([7; 32]),
                })
            };
            let body = serde_json::json!({
                "source": source, "parts": [part(number, etag), part(2, "\"other\"")],
            });
            let id = uuid(ID).unwrap();
            let Operation::Complete(_, complete) = Route::Complete(id)
                .decode(body.to_string().as_bytes())
                .unwrap()
            else {
                panic!("expected completion");
            };
            complete.receipts(count).map(|accepted| accepted.count())
        };
        assert_eq!(check(1, "\"tag\"", 2), Ok(2));
        assert_eq!(check(1, &format!("\"{}\"", "x".repeat(126)), 2), Ok(2));
        for tag in ["tag", "\"\"", "\"nested\"quote\""] {
            assert_eq!(check(1, tag, 2), Err(WireError::Invalid));
        }
        assert_eq!(
            check(1, &format!("\"{}\"", "x".repeat(127)), 2),
            Err(WireError::Invalid)
        );
        assert_eq!(check(2, "\"tag\"", 2), Err(WireError::Invalid));
        assert_eq!(check(1, "\"tag\"", 1), Err(WireError::Invalid));
    }
}
