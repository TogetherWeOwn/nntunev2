//! JSON chart API: `GET /chart/<genre>/tracks` lists tracks in chart
//! order, and `GET /track/<id>` adds the ISRC used for exact matching.
//! The API reports failures, including quota, as an `error` object in a
//! 200 response.

use crate::{clean, is_isrc, Entry, FeedError, MAX_CHART};
use serde::de::DeserializeOwned;
use serde::Deserialize;

/// The API's "quota exceeded" error code.
const QUOTA_EXCEEDED: u32 = 4;
/// The API's "no data" error code.
const NO_DATA: u32 = 800;

#[derive(Deserialize)]
struct ApiError {
    code: Option<u32>,
}
#[derive(Deserialize)]
struct Chart {
    error: Option<ApiError>,
    data: Option<Vec<Track>>,
}
#[derive(Deserialize)]
struct Track {
    error: Option<ApiError>,
    id: Option<u64>,
    title: Option<String>,
    position: Option<u32>,
    isrc: Option<String>,
    artist: Option<Artist>,
}
#[derive(Deserialize)]
struct Artist {
    name: Option<String>,
}

/// Parses a JSON object body. Derived structs would also accept a
/// positional array, letting a malformed envelope pass as an empty chart.
/// Deserialising directly (not via `Value`) rejects a repeated field, so a
/// second `error` can't mask the first.
fn object<T: DeserializeOwned>(body: &[u8]) -> Result<T, FeedError> {
    if body.trim_ascii_start().first() != Some(&b'{') {
        return Err(FeedError::Malformed);
    }
    serde_json::from_slice(body).map_err(|_| FeedError::Malformed)
}

/// `Ok(true)` when the API had no data, `Ok(false)` when there was no error.
fn check(error: Option<ApiError>) -> Result<bool, FeedError> {
    match error.map(|e| e.code) {
        None => Ok(false),
        Some(Some(NO_DATA)) => Ok(true),
        Some(Some(QUOTA_EXCEEDED)) => Err(FeedError::RateLimited),
        Some(_) => Err(FeedError::Upstream(200)),
    }
}

/// Chart rows with an ID, artist and title. A missing position falls
/// back to the row's place in the list.
pub fn parse_chart(body: &[u8]) -> Result<Vec<Entry>, FeedError> {
    let chart: Chart = object(body)?;
    if check(chart.error)? {
        return Ok(Vec::new());
    }
    let data = chart.data.ok_or(FeedError::Malformed)?;
    let rows = (1..).zip(data).filter_map(|(row, t)| {
        Some(Entry {
            position: t.position.filter(|p| *p > 0).unwrap_or(row),
            artist: clean(&t.artist?.name?)?,
            title: clean(&t.title?)?,
            track_ref: Some(t.id?.to_string()),
            ..Entry::default()
        })
    });
    Ok(rows.take(MAX_CHART).collect())
}

/// The track's ISRC, uppercased; `None` when absent, malformed or unknown.
pub fn parse_track_isrc(body: &[u8]) -> Result<Option<String>, FeedError> {
    let track: Track = object(body)?;
    if check(track.error)? {
        return Ok(None);
    }
    let isrc = track.isrc.map(|i| i.trim().to_ascii_uppercase());
    Ok(isrc.filter(|i| is_isrc(i)))
}
