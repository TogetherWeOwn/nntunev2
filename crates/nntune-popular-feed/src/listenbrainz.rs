//! ListenBrainz popularity responses (CC0 statistics) parsed into
//! [`Entry`] lists.
//!
//! Recording tags are MusicBrainz supplementary data (CC BY-NC-SA). They
//! are read only to apply the genre blocklist while parsing and never
//! reach an [`Entry`], so nothing downstream can cache or store them.

use crate::{is_mbid, Entry, FeedError};
use serde::Deserialize;

#[cfg(test)]
mod tests;

/// Entries kept per artist; the response lists every recording.
pub const PER_ARTIST: usize = 25;

#[derive(Deserialize)]
struct Sitewide {
    payload: SitewidePayload,
}
#[derive(Deserialize)]
struct SitewidePayload {
    #[serde(default)]
    recordings: Vec<WireRecording>,
}
#[derive(Deserialize)]
struct WireRecording {
    recording_mbid: Option<String>,
    release_mbid: Option<String>,
    #[serde(default)]
    artist_mbids: Option<Vec<String>>,
    listen_count: Option<u64>,
    total_listen_count: Option<u64>,
    #[serde(default)]
    tags: Option<Vec<WireTag>>,
}
#[derive(Deserialize)]
struct WireTag {
    genre_mbid: Option<String>,
}

fn mbid(raw: Option<&str>) -> Option<String> {
    raw.map(str::to_ascii_lowercase).filter(|m| is_mbid(m))
}

/// Keeps entries with a valid recording MBID and no blocked genre.
fn entries(wire: Vec<WireRecording>, blocked_genres: &[String]) -> Vec<Entry> {
    wire.into_iter()
        .filter(|w| {
            let tags = w.tags.as_deref().unwrap_or_default();
            !tags
                .iter()
                .any(|t| mbid(t.genre_mbid.as_deref()).is_some_and(|g| blocked_genres.contains(&g)))
        })
        .filter_map(|w| {
            Some(Entry {
                recording_mbid: mbid(w.recording_mbid.as_deref())?,
                release_mbid: mbid(w.release_mbid.as_deref()),
                artist_mbids: (w.artist_mbids.unwrap_or_default().iter())
                    .filter_map(|a| mbid(Some(a.as_str())))
                    .collect(),
                listen_count: w.listen_count.or(w.total_listen_count).unwrap_or(0),
            })
        })
        .collect()
}

pub fn parse_sitewide(body: &[u8]) -> Result<Vec<Entry>, FeedError> {
    let wire: Sitewide = serde_json::from_slice(body).map_err(|_| FeedError::Malformed)?;
    Ok(entries(wire.payload.recordings, &[]))
}

pub fn parse_artist_top(body: &[u8], blocked_genres: &[String]) -> Result<Vec<Entry>, FeedError> {
    let wire: Vec<WireRecording> =
        serde_json::from_slice(body).map_err(|_| FeedError::Malformed)?;
    let mut out = entries(wire, blocked_genres);
    out.truncate(PER_ARTIST);
    Ok(out)
}
