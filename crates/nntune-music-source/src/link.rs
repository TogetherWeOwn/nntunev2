//! Signed file links. Neither type ever prints its URL: a source may put
//! the grant in the path as well as the query.

use serde::{Deserialize, Serialize};

/// Wire shape of `GET /v1/jobs/{job_id}/files`. Every URL shares
/// `expires_at`; non-audio files (cover art, booklets) are listed too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFileList {
    pub job: String,
    pub expires_at: u64,
    pub files: Vec<WireListedFile>,
}

/// `Debug` hides `url`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireListedFile {
    pub name: String,
    pub bytes: u64,
    pub content_type: String,
    pub url: String,
}

impl std::fmt::Debug for WireListedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WireListedFile")
            .field("name", &self.name)
            .field("bytes", &self.bytes)
            .field("content_type", &self.content_type)
            .field("url", &"<redacted>")
            .finish()
    }
}

/// A signed file link. `Debug` hides the whole URL: a source may put
/// the grant in the path as well as the query.
#[derive(Clone, PartialEq, Eq)]
pub struct SignedLink {
    pub url: String,
    pub expires_at_unix: u64,
}

/// Longest grant lifetime accepted: the contract's 15 minutes plus 60 s
/// of clock skew.
pub const MAX_LINK_LIFETIME_S: u64 = 960;

impl SignedLink {
    /// True while the grant is unexpired and within the contract's
    /// lifetime, judged by the caller's trusted clock. Check it before
    /// every download.
    pub fn is_usable(&self, now_unix: u64) -> bool {
        self.expires_at_unix > now_unix && self.expires_at_unix - now_unix <= MAX_LINK_LIFETIME_S
    }
}

impl std::fmt::Debug for SignedLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedLink")
            .field("url", &"<redacted>")
            .field("expires_at_unix", &self.expires_at_unix)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_lifetime_is_bounded() {
        let l = SignedLink {
            url: String::new(),
            expires_at_unix: 1_960,
        };
        assert!(l.is_usable(1_000) && l.is_usable(1_959));
        assert!(!l.is_usable(1_960), "expired");
        assert!(!l.is_usable(999), "longer than the contract allows");
    }

    #[test]
    fn signed_link_debug_hides_the_url() {
        let url = "https://s.example.com/grant-zzz/f1?sig=yyy".to_owned();
        let l = SignedLink {
            url: url.clone(),
            expires_at_unix: 1,
        };
        let w = WireListedFile {
            name: "1".into(),
            bytes: 1,
            content_type: "audio/flac".into(),
            url,
        };
        for shown in [format!("{l:?}"), format!("{w:?}")] {
            assert!(
                !shown.contains("zzz") && !shown.contains("yyy") && shown.contains('1'),
                "{shown}"
            );
        }
    }
}
