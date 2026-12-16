//! Security-sensitive: where a stored S3 key lives in its bucket. Every storage request a preview can make
//! goes through [`StoragePrefix`]; outside a preview it is the identity, so stored keys are the paths.

use std::borrow::Cow;

/// The one bucket preview test sites store private audio in, each under its own `pr<N>/`.
pub const PREVIEW_BUCKET: &str = "nntunev2-preview-private";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoragePrefix(Option<String>);

/// The site number of a preview origin as deploy_test_site.py names it, and nothing else.
pub fn preview_site(origin: &str) -> Option<&str> {
    let rest = origin.strip_prefix("https://ts-nntunev2-pr")?;
    let (number, host) = rest.split_once("-web.")?;
    let subdomain = host.strip_suffix(".workers.dev")?;
    let valid_subdomain = (1..=63).contains(&subdomain.len())
        && subdomain
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !subdomain.starts_with('-');
    (site_number(number) && valid_subdomain).then_some(number)
}

fn site_number(number: &str) -> bool {
    (1..=9).contains(&number.len())
        && number.bytes().all(|b| b.is_ascii_digit())
        && !number.starts_with('0')
}

impl StoragePrefix {
    /// Stored keys are the storage paths: production, staging and every bucket but the preview one.
    pub const IDENTITY: Self = Self(None);

    /// A preview site's own `pr<N>/`, only in the preview bucket.
    pub fn preview(site: &str, bucket: &str) -> Option<Self> {
        (site_number(site) && bucket == PREVIEW_BUCKET).then(|| Self(Some(format!("pr{site}/"))))
    }

    /// The prefix a deployment may use: the identity outside the preview bucket, its own `pr<N>/` on a test
    /// site, and nothing when a test-site flag meets another bucket or the preview bucket has no test site.
    pub fn for_deployment(test_site_origin: Option<&str>, bucket: &str) -> Option<Self> {
        match test_site_origin {
            None => (bucket != PREVIEW_BUCKET).then_some(Self::IDENTITY),
            Some(origin) => Self::preview(preview_site(origin)?, bucket),
        }
    }

    pub fn is_identity(&self) -> bool {
        self.0.is_none()
    }

    /// The request path for a stored key. The preview bucket is reachable only through a preview's prefix,
    /// and a prefix only in the preview bucket.
    pub fn path(&self, bucket: &str, key: &str) -> Option<String> {
        ((bucket == PREVIEW_BUCKET) != self.is_identity())
            .then(|| format!("/{bucket}/{}{key}", self.0.as_deref().unwrap_or("")))
    }

    /// The object key in the bucket for a stored key.
    pub fn object_key<'a>(&self, key: &'a str) -> Cow<'a, str> {
        match &self.0 {
            None => Cow::Borrowed(key),
            Some(prefix) => Cow::Owned(format!("{prefix}{key}")),
        }
    }

    /// Storage echoes object keys in `<Key>`; give them back as stored keys. Refuses a key outside the prefix.
    pub fn stored_keys(&self, body: Vec<u8>) -> Option<Vec<u8>> {
        let Some(prefix) = &self.0 else {
            return Some(body);
        };
        const OPEN: &[u8] = b"<Key>";
        let mut out = Vec::with_capacity(body.len());
        let mut rest = body.as_slice();
        while let Some(at) = rest.windows(OPEN.len()).position(|w| w == OPEN) {
            let after = &rest[at + OPEN.len()..];
            let key = after.strip_prefix(prefix.as_bytes())?;
            out.extend_from_slice(&rest[..at + OPEN.len()]);
            rest = key;
        }
        out.extend_from_slice(rest);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const SITE: &str = "https://ts-nntunev2-pr3219-web.example.workers.dev";
    const MEDIA: &str = "media/abababababab40ab80ababababababab/cdcdcdcdcdcd40cd80cdcdcdcdcdcdcd";
    const PAGE: &str = "media-digests/abababababab40ab80ababababababab/cdcdcdcdcdcd40cd80cdcdcdcdcdcdcd/00000000000000000000000000000001/00000000";

    #[test]
    fn production_and_staging_paths_are_the_stored_keys() {
        for bucket in ["nntune-prod", "nntune-staging"] {
            let identity = StoragePrefix::for_deployment(None, bucket).expect("identity");
            assert!(identity.is_identity());
            for key in [MEDIA, PAGE] {
                assert_eq!(identity.path(bucket, key), Some(format!("/{bucket}/{key}")));
                assert_eq!(identity.object_key(key), key);
            }
            let echo = format!("<Bucket>{bucket}</Bucket><Key>{MEDIA}</Key>").into_bytes();
            assert_eq!(identity.stored_keys(echo.clone()), Some(echo));
        }
    }

    #[test]
    fn a_preview_stores_under_its_own_number_and_reads_back_through_the_same_mapping() {
        let prefix =
            StoragePrefix::for_deployment(Some(SITE), PREVIEW_BUCKET).expect("own preview");
        let mut bucket: HashMap<String, Vec<u8>> = HashMap::new();
        // Upload: media and a digest page, by request path.
        for (key, body) in [(MEDIA, b"sealed".as_slice()), (PAGE, b"page".as_slice())] {
            let path = prefix.path(PREVIEW_BUCKET, key).expect("preview path");
            assert_eq!(path, format!("/{PREVIEW_BUCKET}/pr3219/{key}"));
            bucket.insert(path, body.to_vec());
        }
        // Storage echoes the object key; the caller sees the stored key it asked for.
        let echo = format!("<Key>{}</Key>", prefix.object_key(MEDIA)).into_bytes();
        assert_eq!(
            prefix.stored_keys(echo),
            Some(format!("<Key>{MEDIA}</Key>").into_bytes())
        );
        // Read: the same stored keys find the same objects, and nothing lives outside pr3219/.
        let reader = StoragePrefix::for_deployment(Some(SITE), PREVIEW_BUCKET).expect("reader");
        assert_eq!(
            bucket
                .get(&reader.path(PREVIEW_BUCKET, MEDIA).expect("read"))
                .map(Vec::as_slice),
            Some(&b"sealed"[..])
        );
        assert_eq!(
            bucket
                .get(&reader.path(PREVIEW_BUCKET, PAGE).expect("read"))
                .map(Vec::as_slice),
            Some(&b"page"[..])
        );
        assert!(bucket
            .keys()
            .all(|path| path.starts_with(&format!("/{PREVIEW_BUCKET}/pr3219/"))));
    }

    #[test]
    fn other_previews_production_names_and_ambiguous_shapes_are_refused() {
        let own = StoragePrefix::for_deployment(Some(SITE), PREVIEW_BUCKET).expect("own");
        let other = "https://ts-nntunev2-pr3218-web.example.workers.dev";
        let other = StoragePrefix::for_deployment(Some(other), PREVIEW_BUCKET).expect("other");
        assert_ne!(own, other);
        // A sender or reader built without its prefix cannot reach the preview bucket, nor a prefix another.
        assert_eq!(StoragePrefix::IDENTITY.path(PREVIEW_BUCKET, MEDIA), None);
        assert_eq!(own.path("nntune-prod", MEDIA), None);
        // Another preview's echo is refused rather than mapped.
        assert_eq!(
            own.stored_keys(format!("<Key>{}</Key>", other.object_key(MEDIA)).into_bytes()),
            None
        );
        assert_eq!(
            own.stored_keys(format!("<Key>{MEDIA}</Key>").into_bytes()),
            None
        );
        for refused in [
            StoragePrefix::for_deployment(Some(SITE), "nntune-prod"),
            StoragePrefix::for_deployment(Some(SITE), "nntune-staging"),
            StoragePrefix::for_deployment(Some("https://nntune.com"), "nntune-prod"),
            StoragePrefix::for_deployment(Some("https://nntune.com"), PREVIEW_BUCKET),
            StoragePrefix::for_deployment(None, PREVIEW_BUCKET),
            StoragePrefix::for_deployment(
                Some("https://ts-nntunev2-pr0-web.example.workers.dev"),
                PREVIEW_BUCKET,
            ),
            StoragePrefix::for_deployment(
                Some("https://ts-nntunev2-pr1-web.evil.example"),
                PREVIEW_BUCKET,
            ),
            StoragePrefix::preview("12/..", PREVIEW_BUCKET),
            StoragePrefix::preview("7", "nntune-prod"),
        ] {
            assert_eq!(refused, None);
        }
    }
}
