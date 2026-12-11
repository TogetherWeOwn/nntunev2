pub mod chart_api;
pub mod fetch;
pub mod html_chart;
pub mod listenbrainz;
pub mod matching;
pub mod plan;
pub mod rss_chart;
pub mod settings;
#[cfg(test)]
mod tests;

use serde::de::{value::MapAccessDeserializer, Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::{fmt, marker::PhantomData};

pub const MAX_CHART: usize = 200;

pub const MAX_BODY: usize = 1 << 20;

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

fn clean(s: &str) -> Option<String> {
    let out = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!out.is_empty() && !out.chars().any(char::is_control)).then_some(out)
}

/// A JSON object only (derived structs also take arrays); repeats still fail.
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
