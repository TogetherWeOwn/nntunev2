//! Popular-tracks auto-feed (queue row 161p): a deterministic scheduled
//! job that finds popular recordings the catalogue lacks and adds them to
//! the missing-track request queue as `auto-popular`, below human requests.
//!
//! Matching is exact on MusicBrainz IDs; entries without a recording MBID
//! are skipped. Nothing calls this crate yet; the feed stays dormant.

pub mod client;
pub mod listenbrainz;

use serde::{Deserialize, Serialize};

/// Lowercase hyphenated UUID, the only MBID form the feed accepts.
pub fn is_mbid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// One popular recording, CC0 fields only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub recording_mbid: String,
    pub release_mbid: Option<String>,
    pub artist_mbids: Vec<String>,
    pub listen_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedError {
    Transport,
    Upstream(u16),
    RateLimited,
    Malformed,
    Store,
}
