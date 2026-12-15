//! Security-sensitive: how the R2 preview bucket pins what a preview stores.
//!
//! R2 keeps no object versions, so a version pin cannot exist there and an entity-tag alone is not identity.
//! Like Kofra, a stored object lives at `{logical key}/{content address}`, written only with `If-None-Match: *`,
//! and its pin is that address plus the entity-tag storage returned. Every read sends `If-Match` with the tag,
//! so storage refuses a changed object, and the reader still compares the returned tag and authenticates bytes.

use crate::s3_kofra::{content_address, strong_etag};

const PREFIX: &str = "r2-preview:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct R2PreviewPin<'a> {
    address: &'a str,
    etag: &'a str,
}

impl<'a> R2PreviewPin<'a> {
    pub fn parse(pin: &'a str) -> Option<Self> {
        let (address, etag) = pin.strip_prefix(PREFIX)?.split_once(':')?;
        (content_address(address) && strong_etag(etag)).then_some(Self { address, etag })
    }

    /// The pin for what storage reported after a write. R2 has no versions, so a reported one is a
    /// configuration this pin cannot describe and is refused, not dropped.
    pub fn encode(address: &str, etag: &str, version: Option<&str>) -> Option<String> {
        if version.is_some_and(|version| version != "null") {
            return None;
        }
        let pin = format!("{PREFIX}{address}:{etag}");
        R2PreviewPin::parse(&pin)?;
        Some(pin)
    }

    /// The stored key to read and its query; R2 takes no version selector.
    pub fn request(self, logical_key: &str) -> (String, String) {
        (format!("{logical_key}/{}", self.address), String::new())
    }

    /// The `If-Match` value every read of this object sends.
    pub fn etag(self) -> &'a str {
        self.etag
    }

    pub fn matches(self, etag: Option<&str>, version: Option<&str>) -> bool {
        etag == Some(self.etag) && version.is_none_or(|version| version == "null")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s3_kofra::KofraPin;
    use crate::s3_locator::{S3Binding, S3Locator, S3Provider};
    use crate::s3_storage_prefix::{StoragePrefix, PREVIEW_BUCKET};

    const KEY: &str = "media/01010101010141018101010101010101/02020202020242028202020202020202";
    const ETAG: &str = "\"9b2cf535f27731c974343645a3985328-2\"";

    fn address() -> String {
        "c".repeat(64)
    }

    #[test]
    fn a_pin_is_the_content_address_and_the_returned_tag() {
        let pin = R2PreviewPin::encode(&address(), ETAG, None).unwrap();
        assert_eq!(pin, format!("r2-preview:{}:{ETAG}", address()));
        let parsed = R2PreviewPin::parse(&pin).unwrap();
        assert_eq!(
            parsed.request("canonical"),
            (format!("canonical/{}", address()), String::new())
        );
        assert_eq!(parsed.etag(), ETAG);
        assert!(parsed.matches(Some(ETAG), None));
        assert!(parsed.matches(Some(ETAG), Some("null")));
        // A changed tag, a missing tag or a version this pin cannot describe is not this object.
        assert!(!parsed.matches(Some("\"9b2cf535f27731c974343645a3985329-2\""), None));
        assert!(!parsed.matches(None, None));
        assert!(!parsed.matches(Some(ETAG), Some("v1")));
        assert_eq!(
            R2PreviewPin::encode(&address(), ETAG, Some("null")),
            Some(pin)
        );
    }

    #[test]
    fn a_tag_alone_a_fabricated_version_or_a_malformed_pin_is_refused() {
        let address = address();
        for refused in [
            R2PreviewPin::encode(&address, ETAG, Some("v1")),
            R2PreviewPin::encode(&address, "W/\"weak\"", None),
            R2PreviewPin::encode(&address, "\"\"", None),
            R2PreviewPin::encode(&address, "\"a:b\"", None),
            R2PreviewPin::encode(&address, "\"a,b\"", None),
            R2PreviewPin::encode("../escape", ETAG, None),
            R2PreviewPin::encode(&"C".repeat(64), ETAG, None),
        ] {
            assert_eq!(refused, None);
        }
        for refused in [
            ETAG.to_owned(),
            format!("r2-preview:{ETAG}"),
            format!("r2-preview:{address}"),
            format!("r2-preview:{address}:{ETAG}:v1"),
            format!("kofra:{address}:{ETAG}:"),
        ] {
            assert_eq!(R2PreviewPin::parse(&refused), None);
        }
    }

    #[test]
    fn only_the_preview_bucket_behind_its_own_prefix_is_r2() {
        let own = StoragePrefix::preview("12", PREVIEW_BUCKET).unwrap();
        assert_eq!(S3Provider::of(PREVIEW_BUCKET, &own), S3Provider::R2Preview);
        assert!(!KofraPin::bucket(PREVIEW_BUCKET));
        // Without a prefix the preview bucket is unreachable anyway; it is never content-addressed by default.
        assert_eq!(
            S3Provider::of(PREVIEW_BUCKET, &StoragePrefix::IDENTITY),
            S3Provider::Versioned
        );
        for bucket in ["nntune-staging", "nntune-prod"] {
            assert_eq!(
                S3Provider::of(bucket, &StoragePrefix::IDENTITY),
                S3Provider::Kofra
            );
        }
        assert_eq!(
            S3Provider::of("nntunev2-private", &StoragePrefix::IDENTITY),
            S3Provider::Versioned
        );
    }

    #[test]
    fn each_provider_encodes_only_its_own_pin() {
        let address = address();
        let r2 = S3Provider::R2Preview
            .content_pin(&address, ETAG, None)
            .unwrap();
        let kofra = S3Provider::Kofra.content_pin(&address, ETAG, None).unwrap();
        assert_eq!(kofra, KofraPin::encode(&address, ETAG, None).unwrap());
        assert_eq!(r2, R2PreviewPin::encode(&address, ETAG, None).unwrap());
        assert_eq!(
            S3Provider::Versioned.content_pin(&address, ETAG, None),
            None
        );
        assert_eq!(
            S3Provider::R2Preview.content_pin(&address, ETAG, Some("v")),
            None
        );
        // Kofra keeps recording a provider version it was given.
        assert!(S3Provider::Kofra
            .content_pin(&address, ETAG, Some("v"))
            .is_some());
    }

    #[test]
    fn the_preview_bucket_holds_only_r2_bindings_and_r2_bindings_only_there() {
        let pin = R2PreviewPin::encode(&address(), ETAG, None).unwrap();
        let binding = S3Binding::from_pin(PREVIEW_BUCKET, pin.clone());
        assert!(matches!(binding, S3Binding::R2Preview(_)));
        assert_eq!(binding.storage_pin(), Some(pin.as_str()));
        assert_eq!(binding.if_match(), Some(ETAG));
        assert_eq!(
            binding.read_request(KEY),
            Some((format!("{KEY}/{}", address()), String::new()))
        );
        assert!(binding.matches_headers(Some(ETAG), None));
        assert!(!binding.matches_headers(Some("\"other\""), None));
        assert!(!binding.matches_headers(None, None));

        let locator = S3Locator::new(PREVIEW_BUCKET.into(), KEY.into(), binding.clone()).unwrap();
        let round_trip = S3Locator::parse(&serde_json::to_vec(&locator).unwrap()).unwrap();
        assert!(round_trip == locator);

        // Elsewhere the same string is an opaque version, never an R2 binding.
        for bucket in ["nntune-prod", "nntune-staging", "nntunev2-private"] {
            assert!(matches!(
                S3Binding::from_pin(bucket, pin.clone()),
                S3Binding::VersionId(_)
            ));
            assert!(S3Locator::new(bucket.into(), KEY.into(), binding.clone()).is_err());
        }
        // In the preview bucket a version, a bare tag or a Kofra pin is a wrong configuration.
        let kofra = KofraPin::encode(&address(), ETAG, None).unwrap();
        for wrong in [
            S3Binding::VersionId("v1".into()),
            S3Binding::Etag(ETAG.into()),
            S3Binding::Kofra(kofra.clone()),
            S3Binding::from_pin(PREVIEW_BUCKET, kofra),
            S3Binding::from_pin(PREVIEW_BUCKET, "v1".into()),
        ] {
            assert!(S3Locator::new(PREVIEW_BUCKET.into(), KEY.into(), wrong).is_err());
        }
    }

    #[test]
    fn versioned_and_kofra_bindings_are_unchanged() {
        let kofra = KofraPin::encode(&address(), ETAG, Some("v2")).unwrap();
        let binding = S3Binding::from_pin("nntune-prod", kofra.clone());
        assert!(binding == S3Binding::Kofra(kofra));
        assert_eq!(binding.if_match(), None);
        assert_eq!(
            binding.read_request(KEY),
            Some((format!("{KEY}/{}", address()), "versionId=v2".into()))
        );
        let versioned = S3Binding::from_pin("nntunev2-private", "Opaque+/=".into());
        assert!(versioned == S3Binding::VersionId("Opaque+/=".into()));
        assert_eq!(versioned.if_match(), None);
        assert_eq!(
            versioned.read_request(KEY),
            Some((KEY.into(), "versionId=Opaque%2B%2F%3D".into()))
        );
        assert_eq!(
            serde_json::to_string(&versioned).unwrap(),
            "{\"version_id\":\"Opaque+/=\"}"
        );
    }
}
