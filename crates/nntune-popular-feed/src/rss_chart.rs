//! RSS-style JSON chart (`feed.results`, most played first). Rows carry
//! only artist and title, so they go through the request matcher. Every
//! level must be a JSON object.

use crate::{clean, Entry, FeedError, Obj, MAX_BODY, MAX_CHART};
use serde::Deserialize;

#[derive(Deserialize)]
struct Doc {
    feed: Obj<Feed>,
}
#[derive(Deserialize)]
struct Feed {
    #[serde(default)]
    results: Vec<Obj<Row>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    artist_name: Option<String>,
    name: Option<String>,
    kind: Option<String>,
}

pub fn parse(body: &[u8]) -> Result<Vec<Entry>, FeedError> {
    if body.len() > MAX_BODY {
        return Err(FeedError::Malformed);
    }
    let Obj(doc): Obj<Doc> = serde_json::from_slice(body).map_err(|_| FeedError::Malformed)?;
    let rows = (1..)
        .zip(doc.feed.0.results)
        .filter_map(|(position, Obj(r))| {
            r.kind.filter(|k| k == "songs")?;
            Some(Entry {
                position,
                artist: clean(&r.artist_name?)?,
                title: clean(&r.name?)?,
                ..Entry::default()
            })
        });
    Ok(rows.take(MAX_CHART).collect())
}
