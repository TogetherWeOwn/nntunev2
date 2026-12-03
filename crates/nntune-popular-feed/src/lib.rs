//! Popular-tracks auto-feed (queue row 161p): a deterministic scheduled
//! job that reads public popularity charts, finds tracks the catalogue
//! lacks and adds them to the missing-track request queue as
//! `auto-popular`, below human requests.
//!
//! Each source parser yields [`Entry`] values in chart order. Entries with
//! an ISRC or MusicBrainz ID match exactly; artist-and-title entries go
//! through the request matcher, and anything short of near-exact waits for
//! admin review. Nothing calls this crate yet; the feed stays dormant.

pub mod chart_api;
pub mod html_chart;
pub mod listenbrainz;
pub mod rss_chart;
#[cfg(test)]
mod tests;

use serde::de::{value::MapAccessDeserializer, Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::{fmt, marker::PhantomData};

/// Most entries any one chart contributes.
pub const MAX_CHART: usize = 200;

/// Largest chart body the text parsers read, which bounds their memory;
/// a bigger one is `Malformed`.
pub const MAX_BODY: usize = 4 << 20;

/// Lowercase hyphenated UUID, the only MBID form the feed accepts.
pub fn is_mbid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// ISO 3901 code in canonical form: two letters, three alphanumerics,
/// seven digits, uppercase.
pub fn is_isrc(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 12
        && b[..2].iter().all(u8::is_ascii_uppercase)
        && b[2..5]
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && b[5..].iter().all(u8::is_ascii_digit)
}

/// One chart row. Only the fields a source provides are set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// 1-based chart position.
    pub position: u32,
    pub artist: String,
    pub title: String,
    pub isrc: Option<String>,
    pub recording_mbid: Option<String>,
    pub release_mbid: Option<String>,
    pub artist_mbids: Vec<String>,
    /// Source-local track ID for a follow-up lookup (for example an ISRC).
    pub track_ref: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedError {
    Transport,
    Upstream(u16),
    RateLimited,
    Malformed,
    Store,
}

/// Trims and collapses whitespace; `None` when nothing is left or a
/// control character (NUL, escape and so on) remains.
fn clean(s: &str) -> Option<String> {
    let out = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!out.is_empty() && !out.chars().any(char::is_control)).then_some(out)
}

/// A JSON object only. Derived structs also accept a positional array;
/// this keeps their check for repeated fields.
struct Obj<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Obj<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = T;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map))
            }
        }
        d.deserialize_map(V(PhantomData)).map(Obj)
    }
}
