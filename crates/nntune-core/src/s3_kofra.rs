use crate::s3_signing::encode_query_value;

#[derive(Clone, Copy)]
pub struct KofraPin<'a> {
    address: &'a str,
    etag: &'a str,
    version: Option<&'a str>,
}

impl<'a> KofraPin<'a> {
    pub fn bucket(bucket: &str) -> bool {
        matches!(bucket, "nntune-staging" | "nntune-prod")
    }

    pub fn parse(pin: &'a str) -> Option<Self> {
        if pin.len() > 1024 {
            return None;
        }
        let (address, rest) = pin.strip_prefix("kofra:")?.split_once(':')?;
        let (etag, version) = rest.split_once(':')?;
        if !content_address(address)
            || !strong_etag(etag)
            || version == "null"
            || !version.bytes().all(|b| b.is_ascii_graphic() && b != b',')
        {
            return None;
        }
        Some(Self {
            address,
            etag,
            version: (!version.is_empty()).then_some(version),
        })
    }

    pub fn encode(address: &str, etag: &str, version: Option<&str>) -> Option<String> {
        let version = version
            .filter(|version| *version != "null")
            .unwrap_or_default();
        let pin = format!("kofra:{address}:{etag}:{version}");
        KofraPin::parse(&pin)?;
        Some(pin)
    }

    pub fn request(self, logical_key: &str) -> (String, String) {
        let key = format!("{logical_key}/{}", self.address);
        let query = self.version.map_or_else(String::new, |version| {
            format!("versionId={}", encode_query_value(version))
        });
        (key, query)
    }

    pub fn matches(self, etag: Option<&str>, version: Option<&str>) -> bool {
        etag == Some(self.etag) && self.version == version.filter(|version| *version != "null")
    }
}

/// An NNTune media content address: 64 lowercase hex digits, safe as the last key segment.
pub(crate) fn content_address(address: &str) -> bool {
    address.len() == 64
        && address
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A quoted strong entity-tag that cannot break a `:`-separated pin.
pub(crate) fn strong_etag(etag: &str) -> bool {
    etag.strip_prefix('"')
        .and_then(|tag| tag.strip_suffix('"'))
        .is_some_and(|tag| {
            (1..=128).contains(&tag.len())
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && !b"\",:".contains(&b))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_provider_versions_are_distinct() {
        let address = "a".repeat(64);
        let etag = "\"abc-2\"";
        let old = KofraPin::encode(&address, etag, None).unwrap();
        let old = KofraPin::parse(&old).unwrap();
        assert_eq!(
            old.request("canonical"),
            (format!("canonical/{address}"), String::new())
        );
        assert!(old.matches(Some(etag), Some("null")));
        assert!(!old.matches(Some("\"changed\""), None));

        let pin = KofraPin::encode(&address, etag, Some("v:2/+=")).unwrap();
        let pin = KofraPin::parse(&pin).unwrap();
        assert_eq!(pin.request("canonical").1, "versionId=v%3A2%2F%2B%3D");
        assert!(!pin.matches(Some(etag), None));
        assert!(pin.matches(Some(etag), Some("v:2/+=")));
        assert!(KofraPin::encode("../escape", etag, None).is_none());
        assert!(KofraPin::encode(&address, "W/\"weak\"", None).is_none());
    }

    #[test]
    fn content_address_is_validated_only_for_kofra() {
        use crate::s3_locator::{S3Binding, S3Locator};

        let pin = KofraPin::encode(&"a".repeat(64), "\"abc\"", None).unwrap();
        let key = "media/01010101010141018101010101010101/02020202020242028202020202020202";
        let binding = S3Binding::from_pin("nntune-staging", pin.clone());
        assert!(matches!(binding, S3Binding::Kofra(_)));
        let locator = S3Locator::new("nntune-staging".into(), key.into(), binding.clone()).unwrap();
        let round_trip = S3Locator::parse(&serde_json::to_vec(&locator).unwrap()).unwrap();
        assert!(round_trip == locator);
        assert!(S3Locator::new("other-bucket".into(), key.into(), binding).is_err());
        assert!(S3Locator::new(
            "nntune-staging".into(),
            key.into(),
            S3Binding::VersionId(pin)
        )
        .is_err());
    }
}
