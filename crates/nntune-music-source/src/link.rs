//! Signed file links. Neither type ever prints its URL: a source may put
//! the grant in the path as well as the query.

use serde::{Deserialize, Serialize};

/// Wire shape of `POST /v1/jobs/{job_id}/files/{file_id}/link`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireLink {
    pub url: String,
    pub expires_at: u64,
}

impl std::fmt::Debug for WireLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let link = SignedLink {
            url: String::new(),
            expires_at_unix: self.expires_at,
        };
        std::fmt::Debug::fmt(&link, f)
    }
}

/// A signed file link. `Debug` hides the whole URL: a source may put
/// the grant in the path as well as the query.
#[derive(Clone, PartialEq, Eq)]
pub struct SignedLink {
    pub url: String,
    pub expires_at_unix: u64,
}

/// Longest grant lifetime the contract allows.
pub const MAX_LINK_LIFETIME_S: u64 = 300;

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
            expires_at_unix: 1_300,
        };
        assert!(l.is_usable(1_000) && l.is_usable(1_299));
        assert!(!l.is_usable(1_300), "expired");
        assert!(!l.is_usable(999), "longer than the contract allows");
    }

    #[test]
    fn signed_link_debug_hides_the_url() {
        let url = "https://s.example.com/grant-zzz/f1?sig=yyy".to_owned();
        let l = SignedLink {
            url: url.clone(),
            expires_at_unix: 1,
        };
        let w = WireLink { url, expires_at: 1 };
        for shown in [format!("{l:?}"), format!("{w:?}")] {
            assert!(
                !shown.contains("zzz") && !shown.contains("yyy") && shown.contains('1'),
                "{shown}"
            );
        }
    }
}
