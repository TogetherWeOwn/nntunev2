//! `GET /v1/search/lyrics`: tracks whose lyrics hold every word of the query.
//!
//! The words live in `public.track_lyrics_index` (migration 0090) in the app
//! database, the track facts in the mirror, so the store reads one then the
//! other. Nothing is cached: a hit must never outlive a takedown.

use serde::Serialize;
use tokio_postgres::types::Type;

use crate::{
    catalogue_credit::{Credit, Credited},
    catalogue_search::{self, TrackHit},
    handlers::StoreError,
    postgres::PgQuery,
};

const MIN_WORDS: usize = 3;
const MAX_LIMIT: usize = 10;
/// Longest matching line shown; a track page has the lyrics themselves.
const SNIPPET_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricsQuery {
    /// The letters and digits of `q`, as the index's `simple` parser splits them.
    pub words: Vec<String>,
    pub limit: usize,
    /// `playable=1`: only what the caller can play now.
    pub playable: bool,
}

/// A track and the one line of its lyrics that matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LyricsHit {
    #[serde(flatten)]
    pub track: TrackHit,
    pub snippet: String,
}

impl Credited for LyricsHit {
    fn recording(&self) -> Option<&str> {
        self.track.recording()
    }

    fn set_credit(&mut self, credit: Credit) {
        self.track.set_credit(credit);
    }
}

/// Parse the raw query string: `q` once (2 to 100 characters, no control
/// characters, at least three words), `limit` once (1 to 10, default 5),
/// `playable` once (`1`); anything else is refused.
pub fn parse_lyrics_query(raw: &str) -> Option<LyricsQuery> {
    let (mut q, mut limit, mut playable) = (None, None, false);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "q" if q.is_none() => q = Some(value.into_owned()),
            "limit" if limit.is_none() && value.bytes().all(|b| b.is_ascii_digit()) => {
                limit = Some(value.parse().unwrap_or(0))
            }
            "playable" if !playable && value == "1" => playable = true,
            _ => return None,
        }
    }
    let q =
        q.filter(|q| (2..=100).contains(&q.chars().count()) && !q.contains(char::is_control))?;
    let words: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let limit = limit.unwrap_or(5);
    ((1..=MAX_LIMIT).contains(&limit) && words.len() >= MIN_WORDS).then_some(LyricsQuery {
        words,
        limit,
        playable,
    })
}

/// Rank by `ts_rank` over the lyrics that hold every word; the snippet is the
/// line holding most of them. Only the first 200 matches are ranked: ranking
/// re-parses each body, so a query of common words ("the of and") would rank
/// the whole table. Takedowns and the lyrics switch are checked
/// again here, so a purge that a late write raced still hides its text.
const MATCH_SQL: &str = "\
WITH q AS (SELECT to_tsquery('simple', $1) AS every, to_tsquery('simple', $2) AS some)
SELECT i.track_id::text AS track_id, coalesce(line.text, '') AS snippet
FROM (SELECT c.track_id, c.body, ts_rank(to_tsvector('simple', c.body), q.every) AS rank
      FROM (SELECT i.track_id, i.lrclib_id, i.body
            FROM public.track_lyrics_index i, q
            WHERE to_tsvector('simple', i.body) @@ q.every
              AND coalesce((SELECT value = '1' FROM public.app_settings WHERE key = 'lyrics_enabled'), true)
              AND NOT EXISTS (SELECT 1 FROM public.track_lyrics_takedowns t WHERE t.track_id IN (i.track_id, i.entry_id))
              AND NOT EXISTS (SELECT 1 FROM public.lrclib_takedowns t WHERE t.lrclib_id = i.lrclib_id)
              AND ($3::text[] IS NULL OR i.track_id = ANY($3::text[]::uuid[]))
            LIMIT 200) c, q
      ORDER BY rank DESC, c.track_id LIMIT $4) i
CROSS JOIN q
LEFT JOIN LATERAL (
    SELECT btrim(l.text) AS text
    FROM regexp_split_to_table(i.body, E'\\r?\\n') WITH ORDINALITY AS l(text, n)
    WHERE to_tsvector('simple', l.text) @@ q.some
    ORDER BY (to_tsvector('simple', l.text) @@ q.every) DESC,
             ts_rank(to_tsvector('simple', l.text), q.some) DESC, l.n
    LIMIT 1) line ON true
ORDER BY i.rank DESC, i.track_id";

/// The matching recordings, best first, with their snippets: `(mbid, snippet)`.
pub(crate) async fn matches(
    db: &impl PgQuery,
    query: &LyricsQuery,
    only: Option<&[String]>,
) -> Result<Vec<(String, String)>, StoreError> {
    let (every, some) = (query.words.join(" & "), query.words.join(" | "));
    let limit = i64::try_from(query.limit).map_err(|_| StoreError)?;
    let rows = db
        .query_typed(
            MATCH_SQL,
            &[
                (&every, Type::TEXT),
                (&some, Type::TEXT),
                (&only, Type::TEXT_ARRAY),
                (&limit, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            let snippet: String = row.try_get("snippet")?;
            Ok((row.try_get("track_id")?, snippet))
        })
        .collect::<Result<_, tokio_postgres::Error>>()
        .map_err(|_| StoreError)
}

/// Attach each match's track from the mirror, keeping the match order; a
/// track the mirror does not know is dropped.
pub(crate) async fn with_tracks(
    mirror: &impl PgQuery,
    found: Vec<(String, String)>,
) -> Result<Vec<LyricsHit>, StoreError> {
    let ids: Vec<String> = found.iter().map(|(id, _)| id.clone()).collect();
    let tracks = catalogue_search::recordings(mirror, &ids).await?;
    Ok(arrange(found, tracks))
}

fn arrange(found: Vec<(String, String)>, tracks: Vec<TrackHit>) -> Vec<LyricsHit> {
    found
        .into_iter()
        .filter_map(|(id, snippet)| {
            let track = tracks.iter().find(|t| t.mbid == id)?.clone();
            let snippet = snippet.chars().take(SNIPPET_CHARS).collect();
            Some(LyricsHit { track, snippet })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_needs_three_words_and_known_parameters() {
        let ok = parse_lyrics_query("q=Hello%2C+is+it++me%3F&limit=10&playable=1").unwrap();
        assert_eq!(ok.words, ["hello", "is", "it", "me"]);
        assert_eq!((ok.limit, ok.playable), (10, true));
        assert_eq!(
            parse_lyrics_query("q=don%27t+stop+me").unwrap().words,
            ["don", "t", "stop", "me"]
        );
        assert_eq!(parse_lyrics_query("q=one+two+three").unwrap().limit, 5);
        let long = format!("q={}", "x+".repeat(51));
        for bad in [
            "",
            "q=one+two",
            "q=one+++two+!!",
            "q=a+b",
            "q=one+two+three&q=four",
            "q=one+two+three&limit=0",
            "q=one+two+three&limit=11",
            "q=one+two+three&type=track",
            "q=one+two+three%00",
            &long,
        ] {
            assert_eq!(parse_lyrics_query(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_hit_keeps_match_order_and_drops_unknown_tracks_and_long_lines() {
        let track = |mbid: &str| TrackHit {
            mbid: mbid.into(),
            title: mbid.into(),
            artist_mbid: None,
            artist: None,
            artists: vec![],
            artist_credit: None,
            release_mbid: None,
            release: None,
            year: None,
            duration_ms: None,
            art_url: None,
            available: false,
            track_id: None,
            explicit: None,
        };
        let found = vec![
            ("b".to_owned(), "line b".to_owned()),
            ("gone".to_owned(), "line".to_owned()),
            ("a".to_owned(), "é".repeat(200)),
        ];
        let hits = arrange(found, vec![track("a"), track("b")]);
        let ids: Vec<_> = hits.iter().map(|h| h.track.mbid.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
        assert_eq!(hits[1].snippet.chars().count(), SNIPPET_CHARS);
        let json = serde_json::to_value(&hits[0]).unwrap();
        assert_eq!(
            (json["mbid"].as_str(), json["snippet"].as_str()),
            (Some("b"), Some("line b"))
        );
    }
}
