//! RSS-style JSON chart (`feed.results`, most played first). Rows carry
//! only artist and title, so they go through the request matcher.

use crate::{clean, Entry, FeedError, MAX_CHART};
use serde::Deserialize;

#[derive(Deserialize)]
struct Doc {
    feed: Feed,
}
#[derive(Deserialize)]
struct Feed {
    #[serde(default)]
    results: Vec<Row>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    artist_name: Option<String>,
    name: Option<String>,
    kind: Option<String>,
}

pub fn parse(body: &[u8]) -> Result<Vec<Entry>, FeedError> {
    let doc: Doc = serde_json::from_slice(body).map_err(|_| FeedError::Malformed)?;
    let rows = (1..).zip(doc.feed.results).filter_map(|(position, r)| {
        if r.kind.as_deref().is_some_and(|k| k != "songs") {
            return None;
        }
        Some(Entry {
            position,
            artist: clean(&r.artist_name?)?,
            title: clean(&r.name?)?,
            ..Entry::default()
        })
    });
    Ok(rows.take(MAX_CHART).collect())
}
