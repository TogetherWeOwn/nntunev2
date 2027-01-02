use serde::Serialize;
use tokio_postgres::types::Type;

use crate::{
    catalogue::Playable,
    catalogue_credit::{Credit, Credited},
    catalogue_search::{self, TrackHit},
    handlers::StoreError,
    postgres::PgQuery,
};

const MIN_WORDS: usize = 3;
const MAX_LIMIT: usize = 10;
const SNIPPET_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricsQuery {
    /// What was typed, with ASCII punctuation as spaces. PostgreSQL finds the words in it, as it
    /// does in the lyrics: `is_alphanumeric` also ends a word at marks such as "्" in "प्यार".
    pub text: String,
    pub limit: usize,
    pub playable: bool,
}

/// Every recording the caller can play. Only this search may read it: the lyrics are in the same
/// database as the list. Sent to the mirror, the list timed out every request that did it (#3103,
/// #3120, #3170), so other routes find their rows first and ask `browser_playable` about those.
#[derive(Debug, Default)]
pub struct EveryPlayable(Playable);

impl EveryPlayable {
    pub(crate) fn new(playable: Playable) -> Self {
        Self(playable)
    }

    fn recordings(&self) -> Vec<&str> {
        self.0.recordings().map(String::as_str).collect()
    }

    pub fn among(&self, found: &[&str]) -> Playable {
        let copies = |mbid: &str| self.0.copies(mbid).to_vec();
        found
            .iter()
            .flat_map(|mbid| {
                copies(mbid)
                    .into_iter()
                    .map(|audio| (mbid.to_string(), audio))
            })
            .collect()
    }
}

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
    let words = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .count();
    let limit = limit.unwrap_or(5);
    ((1..=MAX_LIMIT).contains(&limit) && words >= MIN_WORDS).then(|| LyricsQuery {
        text: q.replace(|c: char| c.is_ascii_punctuation(), " "),
        limit,
        playable,
    })
}

// Either spelling can match the index. Use the matching spelling for the snippet and
// rank, since ts_rank loses word proximity when its top-level operator is OR.
const MATCH_SQL: &str = "\
WITH forms AS (SELECT plainto_tsquery('simple', $1) AS typed, plainto_tsquery('simple', $2) AS spaced)
SELECT i.track_id::text AS track_id, coalesce(line.text, '') AS snippet
FROM (SELECT c.track_id, c.body, matched.every, ts_rank(c.doc, matched.every) AS rank
      FROM (SELECT i.track_id, i.body, to_tsvector('simple', i.body) AS doc
            FROM public.track_lyrics_index i, forms
            WHERE to_tsvector('simple', i.body) @@ (typed || spaced)
              AND coalesce((SELECT value = '1' FROM public.app_settings WHERE key = 'lyrics_enabled'), true)
              AND NOT EXISTS (SELECT 1 FROM public.track_lyrics_takedowns t WHERE t.track_id IN (i.track_id, i.entry_id))
              AND NOT EXISTS (SELECT 1 FROM public.lrclib_takedowns t WHERE t.lrclib_id = i.lrclib_id)
              AND ($3::text[] IS NULL OR i.track_id = ANY($3::text[]::uuid[]))
            LIMIT 200) c, forms,
           LATERAL (SELECT CASE WHEN c.doc @@ typed THEN typed ELSE spaced END AS every) matched
      ORDER BY rank DESC, c.track_id LIMIT $4) i
CROSS JOIN LATERAL (SELECT i.every, replace(i.every::text, ' & ', ' | ')::tsquery AS some) q
LEFT JOIN LATERAL (
    SELECT btrim(l.text) AS text
    FROM regexp_split_to_table(i.body, E'\\r?\\n') WITH ORDINALITY AS l(text, n)
    WHERE to_tsvector('simple', l.text) @@ q.some
    ORDER BY (to_tsvector('simple', l.text) @@ q.every) DESC,
             ts_rank(to_tsvector('simple', l.text), q.some) DESC, l.n
    LIMIT 1) line ON true
ORDER BY i.rank DESC, i.track_id";

pub(crate) async fn matches(
    db: &impl PgQuery,
    query: &LyricsQuery,
    only: Option<&EveryPlayable>,
) -> Result<Vec<(String, String)>, StoreError> {
    let only = only.map(EveryPlayable::recordings);
    // Pasted formatting and Persian half-spaces can stand where the lyrics have a space.
    let spaced = query.text.replace(|c: char| !c.is_alphanumeric(), " ");
    let limit = i64::try_from(query.limit).map_err(|_| StoreError)?;
    let rows = db
        .query_typed(
            MATCH_SQL,
            &[
                (&query.text, Type::TEXT),
                (&spaced, Type::TEXT),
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
        assert_eq!(ok.text, "Hello  is it  me ");
        assert_eq!((ok.limit, ok.playable), (10, true));
        assert_eq!(
            parse_lyrics_query("q=don%27t+stop+me").unwrap().text,
            "don t stop me"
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
            position: None,
            other_prints: Vec::new(),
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
