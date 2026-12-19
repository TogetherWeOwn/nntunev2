use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{de, Deserialize, Deserializer};
use std::{borrow::Cow, fmt, marker::PhantomData};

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

/// Roles are cluster-wide, so production uses its own names and passwords.
/// A test site has one disposable database and one runtime role, so it reads
/// and writes through that role and its one Hyperdrive binding.
#[derive(Debug, PartialEq, Eq)]
pub struct DatabaseTarget {
    pub database: Cow<'static, str>,
    pub reader: Cow<'static, str>,
    pub writer: Cow<'static, str>,
    /// A test site's number; it reads and writes through one runtime role.
    preview: Option<Cow<'static, str>>,
}

pub const STAGING_TARGET: DatabaseTarget = DatabaseTarget {
    database: Cow::Borrowed("nntunev2_staging"),
    reader: Cow::Borrowed("nntune_ingest_session_auth"),
    writer: Cow::Borrowed("nntune_ingest_session_writer"),
    preview: None,
};

pub const PRODUCTION_TARGET: DatabaseTarget = DatabaseTarget {
    database: Cow::Borrowed("nntunev2_production"),
    reader: Cow::Borrowed("nntune_ingest_session_auth_production"),
    writer: Cow::Borrowed("nntune_ingest_session_writer_production"),
    preview: None,
};

use nntune_core::s3_storage_prefix::StoragePrefix;
pub use nntune_core::s3_storage_prefix::{preview_site, PREVIEW_BUCKET as PREVIEW_STORAGE_BUCKET};

impl DatabaseTarget {
    /// The Hyperdrive binding to connect through: the split binding, or the test site's only one.
    pub fn binding<'a>(&self, split: &'a str) -> &'a str {
        if self.preview.is_some() {
            "HYPERDRIVE"
        } else {
            split
        }
    }

    /// Where this target's objects live in `bucket`: a test site's own `pr<N>/` in the preview bucket, the
    /// identity for every other bucket, and nothing for the preview bucket without its test site.
    pub fn storage_prefix(&self, bucket: &str) -> Option<StoragePrefix> {
        match &self.preview {
            Some(site) => StoragePrefix::preview(site, bucket),
            None => (bucket != PREVIEW_STORAGE_BUCKET).then_some(StoragePrefix::IDENTITY),
        }
    }

    #[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
    pub(crate) fn fulfilment_writer(&self, bucket: &str) -> Option<&str> {
        match (&*self.database, bucket) {
            ("nntunev2_staging", "nntune-staging") => Some("nntune_fulfilment_ingest"),
            ("nntunev2_production", "nntune-prod") => Some("nntune_fulfilment_ingest_production"),
            (_, PREVIEW_STORAGE_BUCKET) if self.preview.is_some() => Some(&self.writer),
            _ => None,
        }
    }
}

pub struct Arming<'a> {
    pub stage: Option<&'a str>,
    pub staging_flag: Option<&'a str>,
    pub origin: Option<&'a str>,
    pub bucket: Option<&'a str>,
    pub production_flag: Option<&'a str>,
    pub test_site_origin: Option<&'a str>,
}

pub fn database_target(arming: &Arming) -> Option<DatabaseTarget> {
    let Arming {
        stage,
        staging_flag,
        origin,
        bucket,
        production_flag,
        test_site_origin,
    } = *arming;
    if let Some(site_origin) = test_site_origin {
        // A test site never reaches staging or production, and any staging or production arming refuses it.
        let site = preview_site(site_origin)?;
        let armed_elsewhere =
            stage.is_some() || staging_flag.is_some() || production_flag.is_some();
        if armed_elsewhere || origin != Some(site_origin) || bucket != Some(PREVIEW_STORAGE_BUCKET)
        {
            return None;
        }
        let runtime = format!("ts-nntunev2-pr{site}-runtime");
        return Some(DatabaseTarget {
            database: Cow::Owned(format!("ts-nntunev2-pr{site}-db")),
            reader: Cow::Owned(runtime.clone()),
            writer: Cow::Owned(runtime),
            preview: Some(Cow::Owned(site.to_owned())),
        });
    }
    match (staging_flag, production_flag) {
        (Some(_), None) if staging_enabled(stage, staging_flag) => Some(STAGING_TARGET),
        (None, Some(_)) if production_enabled(stage, origin, bucket, production_flag) => {
            Some(PRODUCTION_TARGET)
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

    const SITE: &str = "https://ts-nntunev2-pr9123-web.example.workers.dev";
    const KEY: &str = "media/abababababab40ab80ababababababab/cdcdcdcdcdcd40cd80cdcdcdcdcdcdcd";

    fn target(
        stage: Option<&str>,
        staging_flag: Option<&str>,
        origin: Option<&str>,
        bucket: Option<&str>,
        production_flag: Option<&str>,
        test_site_origin: Option<&str>,
    ) -> Option<DatabaseTarget> {
        database_target(&Arming {
            stage,
            staging_flag,
            origin,
            bucket,
            production_flag,
            test_site_origin,
        })
    }

    #[test]
    fn selects_one_database_target_per_armed_environment() {
        let prod = (
            Some("https://nntune.com"),
            Some("nntune-prod"),
            Some("true"),
        );
        assert_eq!(
            target(Some("staging"), Some("true"), None, None, None, None),
            Some(STAGING_TARGET)
        );
        assert_eq!(
            target(None, None, prod.0, prod.1, prod.2, None),
            Some(PRODUCTION_TARGET)
        );
        for refused in [
            target(Some("staging"), Some("true"), prod.0, prod.1, prod.2, None),
            target(None, Some("false"), prod.0, prod.1, prod.2, None),
            target(None, Some("true"), prod.0, prod.1, None, None),
            target(
                None,
                None,
                Some("https://staging.nntune.com"),
                prod.1,
                prod.2,
                None,
            ),
            target(None, None, prod.0, Some("nntune-staging"), prod.2, None),
        ] {
            assert_eq!(refused, None);
        }
        assert_ne!(STAGING_TARGET.reader, PRODUCTION_TARGET.reader);
        assert_ne!(STAGING_TARGET.writer, PRODUCTION_TARGET.writer);
        for split in [STAGING_TARGET, PRODUCTION_TARGET] {
            assert_eq!(
                split.binding("PROGRAMMATIC_INGEST_AUTH_DB"),
                "PROGRAMMATIC_INGEST_AUTH_DB"
            );
            assert_eq!(
                split.binding("REQUEST_FULFILMENT_INGEST_DB"),
                "REQUEST_FULFILMENT_INGEST_DB"
            );
            assert_eq!(split.fulfilment_writer(PREVIEW_STORAGE_BUCKET), None);
            for bucket in ["nntune-prod", "nntune-staging"] {
                let prefix = split.storage_prefix(bucket).expect("identity");
                assert_eq!(prefix.path(bucket, KEY), Some(format!("/{bucket}/{KEY}")));
            }
            assert_eq!(split.storage_prefix(PREVIEW_STORAGE_BUCKET), None);
        }
        assert_eq!(
            STAGING_TARGET.fulfilment_writer("nntune-staging"),
            Some("nntune_fulfilment_ingest")
        );
        assert_eq!(
            PRODUCTION_TARGET.fulfilment_writer("nntune-prod"),
            Some("nntune_fulfilment_ingest_production")
        );
    }

    #[test]
    fn a_test_site_reaches_only_its_own_database_through_its_runtime_role() {
        let own = target(
            None,
            None,
            Some(SITE),
            Some(PREVIEW_STORAGE_BUCKET),
            None,
            Some(SITE),
        )
        .expect("the preview's own pair");
        assert_eq!(own.database, "ts-nntunev2-pr9123-db");
        assert_eq!(
            (&*own.reader, &*own.writer),
            ("ts-nntunev2-pr9123-runtime", "ts-nntunev2-pr9123-runtime")
        );
        assert_eq!(own.binding("PROGRAMMATIC_INGEST_AUTH_DB"), "HYPERDRIVE");
        assert_eq!(own.binding("REQUEST_FULFILMENT_INGEST_DB"), "HYPERDRIVE");
        assert_eq!(
            own.fulfilment_writer(PREVIEW_STORAGE_BUCKET),
            Some("ts-nntunev2-pr9123-runtime")
        );
        let prefix = own
            .storage_prefix(PREVIEW_STORAGE_BUCKET)
            .expect("own prefix");
        assert_eq!(
            prefix.path(PREVIEW_STORAGE_BUCKET, KEY),
            Some(format!("/{PREVIEW_STORAGE_BUCKET}/pr9123/{KEY}"))
        );
        assert_eq!(own.storage_prefix("nntune-prod"), None);
        assert_eq!(own.fulfilment_writer("nntune-prod"), None);
        assert_ne!(own, PRODUCTION_TARGET);
        assert_ne!(own, STAGING_TARGET);

        let other = "https://ts-nntunev2-pr9124-web.example.workers.dev";
        let prod = (
            Some("https://nntune.com"),
            Some("nntune-prod"),
            Some("true"),
        );
        for refused in [
            // Another preview's origin as the app origin.
            target(
                None,
                None,
                Some(other),
                Some(PREVIEW_STORAGE_BUCKET),
                None,
                Some(SITE),
            ),
            // Production names, or production or staging arming, alongside the test-site flag.
            target(None, None, prod.0, prod.1, prod.2, Some(SITE)),
            target(None, None, Some(SITE), prod.1, None, Some(SITE)),
            target(
                None,
                None,
                Some(SITE),
                Some(PREVIEW_STORAGE_BUCKET),
                Some("true"),
                Some(SITE),
            ),
            target(
                Some("staging"),
                Some("true"),
                Some(SITE),
                Some(PREVIEW_STORAGE_BUCKET),
                None,
                Some(SITE),
            ),
            target(
                None,
                None,
                Some(SITE),
                Some("nntune-staging"),
                None,
                Some(SITE),
            ),
            target(None, None, Some(SITE), None, None, Some(SITE)),
            // A test-site flag that is not a preview origin.
            target(
                None,
                None,
                prod.0,
                Some(PREVIEW_STORAGE_BUCKET),
                None,
                prod.0,
            ),
            target(
                None,
                None,
                Some("https://ts-nntunev2-prx-web.example.workers.dev"),
                Some(PREVIEW_STORAGE_BUCKET),
                None,
                Some("https://ts-nntunev2-prx-web.example.workers.dev"),
            ),
            target(
                None,
                None,
                Some("https://ts-nntunev2-pr1-web.evil.example"),
                Some(PREVIEW_STORAGE_BUCKET),
                None,
                Some("https://ts-nntunev2-pr1-web.evil.example"),
            ),
        ] {
            assert_eq!(refused, None);
        }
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
