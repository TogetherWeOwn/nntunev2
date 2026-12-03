//! ListenBrainz top recordings of one library artist (CC0 statistics),
//! parsed into [`Entry`] lists in rank order. Entries carry exact
//! MusicBrainz IDs; one without a recording MBID is skipped. The sitewide
//! chart is not used (owner decision, 2026-12-03).
//!
//! Recording tags are MusicBrainz supplementary data (CC BY-NC-SA). They
//! are read only to apply the genre blocklist while parsing and never
//! reach an [`Entry`], so nothing downstream can cache or store them.

use crate::{clean, is_mbid, Entry, FeedError};
use serde::Deserialize;

/// Entries kept per artist; the response lists every recording.
pub const PER_ARTIST: usize = 25;

#[derive(Deserialize)]
struct WireRecording {
    recording_mbid: Option<String>,
    release_mbid: Option<String>,
    #[serde(default)]
    artist_mbids: Option<Vec<String>>,
    artist_name: Option<String>,
    recording_name: Option<String>,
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

/// The artist's top recordings with a valid recording MBID and no blocked
/// genre, at most [`PER_ARTIST`]. The position is the row's rank in the
/// response.
pub fn parse_artist_top(body: &[u8], blocked_genres: &[String]) -> Result<Vec<Entry>, FeedError> {
    let wire: Vec<WireRecording> =
        serde_json::from_slice(body).map_err(|_| FeedError::Malformed)?;
    let blocked_genres: Vec<String> = blocked_genres
        .iter()
        .filter_map(|g| mbid(Some(g.as_str())))
        .collect();
    let blocked = |w: &WireRecording| {
        let tags = w.tags.as_deref().unwrap_or_default();
        tags.iter()
            .any(|t| mbid(t.genre_mbid.as_deref()).is_some_and(|g| blocked_genres.contains(&g)))
    };
    let ranked = (1..)
        .zip(wire)
        .filter(|(_, w)| !blocked(w))
        .filter_map(|(position, w)| {
            Some(Entry {
                position,
                recording_mbid: Some(mbid(w.recording_mbid.as_deref())?),
                release_mbid: mbid(w.release_mbid.as_deref()),
                artist_mbids: (w.artist_mbids.unwrap_or_default().iter())
                    .filter_map(|a| mbid(Some(a.as_str())))
                    .collect(),
                artist: w.artist_name.as_deref().and_then(clean).unwrap_or_default(),
                title: w
                    .recording_name
                    .as_deref()
                    .and_then(clean)
                    .unwrap_or_default(),
                ..Entry::default()
            })
        })
        .take(PER_ARTIST);
    Ok(ranked.collect())
}
