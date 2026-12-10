//! `GET /v1/search/suggest`: typeahead over the popularity-ordered mirror
//! search views (`mb_search_artist`, `mb_search_album`, `mb_search_track`).
//!
//! The catalogue part is cached by the normalised query; only the track
//! `available` flag is per caller, applied after the cache.

use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error, Row};

use crate::{
    catalogue::release_art_path,
    catalogue_credit::{Credit, Credited, CreditedArtist},
    catalogue_search::Only,
    handlers::StoreError,
    postgres::PgQuery,
};

pub const SUGGEST_LIMIT: usize = 8;

/// One statement and one round trip: names that start with the query, ranked
/// as `/v1/search` ranks them (similarity plus `0.3 * ln(1 + releases)`); a symbol-only title
/// is shown, and also matched, as its alias.
/// `$1` is the lowered query, `$2` its LIKE pattern, `$3` the length of the
/// pattern's literal prefix (the part the index narrows on); `$4`, `$5` and `$6`
/// are the artists, release groups and recordings to keep, or NULL for all. A short prefix matches
/// tens of thousands of rows ("the": 880 ms of tracks), so albums start at 4
/// characters and tracks at 5; artists are cheap at any length. Tracks come in
/// eights, more than the slots, so the caller's playable ones can move up.
const PREFIX_SQL: &str = "\
(SELECT 0 AS k, mbid::text AS mbid, name AS title, NULL::text AS artist, NULL::text AS note, \
   NULL::text AS release_mbid, NULL::text AS group_mbid, NULL::text AS artist_mbid \
 FROM mb_search_artist WHERE lower(name) LIKE $2 \
   AND ($4::text[] IS NULL OR mbid = ANY($4::text[]::uuid[])) \
 ORDER BY similarity(name, $1) + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT 3) \
UNION ALL (SELECT 1, mbid::text, name, artist_name, type, NULL, NULL, NULL \
 FROM mb_search_album WHERE $3 >= 4 AND lower(name) LIKE $2 \
   AND ($5::text[] IS NULL OR mbid = ANY($5::text[]::uuid[])) \
 ORDER BY similarity(name, $1) + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT 3) \
UNION ALL (SELECT 2, mbid::text, title, artist_name, NULL, release_mbid::text, release_group_mbid::text, \
   artist_mbid::text FROM ( \
 (SELECT s.mbid, coalesce(d.title, s.title) AS title, s.artist_name, s.release_mbid, s.release_group_mbid, \
    s.artist_mbid, similarity(s.title, $1) + 0.3 * ln(1 + s.pop) AS score \
  FROM mb_search_track s LEFT JOIN mb_recording_display_title d ON d.recording_mbid = s.mbid \
  WHERE $3 >= 5 AND lower(s.title) LIKE $2 \
    AND ($6::text[] IS NULL OR s.mbid = ANY($6::text[]::uuid[])) \
  ORDER BY score DESC, s.title, s.mbid LIMIT 8) \
 UNION ALL \
 (SELECT s.mbid, d.title, s.artist_name, s.release_mbid, s.release_group_mbid, s.artist_mbid, \
    similarity(d.title, $1) + 0.3 * ln(1 + s.pop) AS score \
  FROM mb_recording_display_title d JOIN mb_search_track s ON s.mbid = d.recording_mbid \
  WHERE $3 >= 5 AND lower(d.title) LIKE $2 AND NOT lower(s.title) LIKE $2 \
    AND ($6::text[] IS NULL OR s.mbid = ANY($6::text[]::uuid[])) \
  ORDER BY score DESC, d.title, s.mbid LIMIT 8)) t \
 ORDER BY score DESC, title, mbid LIMIT 8)";

/// Several words that no title starts with ("lover taylor swift"): `<%` finds
/// the query inside "title artist", scored as in `catalogue_search/albums.sql`.
/// Albums only: the track equivalent reads ~1,700 rows and takes ~70 ms.
const FILL_SQL: &str = "\
SELECT 1 AS k, mbid::text AS mbid, name AS title, artist_name AS artist, type AS note \
 FROM mb_search_album WHERE $1 <% search_text \
   AND ($2::text[] IS NULL OR mbid = ANY($2::text[]::uuid[])) \
 ORDER BY greatest(similarity(search_text, $1), 0.8 * word_similarity($1, search_text)) \
   + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT 3";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestQuery {
    pub q: String,
    /// `playable=1`: only what the caller can play now.
    pub playable: bool,
}

pub fn parse_suggest_query(raw: &str) -> Option<SuggestQuery> {
    let (mut q, mut playable) = (None, false);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "q" if q.is_none() => q = Some(value.split_whitespace().collect::<Vec<_>>().join(" ")),
            "playable" if !playable && value == "1" => playable = true,
            _ => return None,
        }
    }
    let q = q.filter(|q| (2..=50).contains(&q.chars().count()) && !q.contains(char::is_control))?;
    // Leading symbols match nothing, so they must not count toward the length gates.
    let q = q
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    Some(SuggestQuery { q, playable })
}

impl SuggestQuery {
    fn like_pattern(&self) -> String {
        format!("{}%", crate::catalogue_search::like_pattern(&self.q))
    }

    /// Characters before the pattern's first `_` wildcard: punctuation
    /// after them narrows nothing, so it must not pass the length gates.
    fn literal_prefix_len(&self) -> i32 {
        let literal = self
            .q
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == ' ');
        literal.count() as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Artist,
    Album,
    Track,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub kind: Kind,
    pub mbid: String,
    pub title: String,
    pub subtitle: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub art_url: Option<String>,
    /// A track's album, where selecting it goes.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub album_mbid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub explicit: Option<bool>,
    /// A track's credited artists; `subtitle` shows them as `artist_credit`.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub artists: Vec<CreditedArtist>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub artist_credit: Option<String>,
}

impl Credited for Suggestion {
    fn recording(&self) -> Option<&str> {
        (self.kind == Kind::Track).then_some(&self.mbid)
    }

    fn set_credit(&mut self, credit: Credit) {
        if let Some(shown) = &credit.artist_credit {
            self.subtitle = format!("Song · {shown}");
        }
        (self.artists, self.artist_credit) = (credit.artists, credit.artist_credit);
    }
}

fn suggestion(row: &Row) -> Result<Suggestion, Error> {
    let artist: Option<String> = row.try_get("artist")?;
    let mbid: String = row.try_get("mbid")?;
    let with_artist = |label: &str| match artist.as_deref() {
        Some(artist) if !artist.is_empty() => format!("{label} · {artist}"),
        _ => label.to_owned(),
    };
    Ok(match row.try_get::<_, i32>("k")? {
        0 => Suggestion {
            kind: Kind::Artist,
            title: row.try_get("title")?,
            subtitle: "Artist".into(),
            art_url: None,
            album_mbid: None,
            available: None,
            artists: Vec::new(),
            artist_credit: None,
            explicit: None,
            mbid,
        },
        1 => {
            let note: Option<String> = row.try_get("note")?;
            Suggestion {
                kind: Kind::Album,
                title: row.try_get("title")?,
                subtitle: with_artist(note.as_deref().filter(|n| !n.is_empty()).unwrap_or("Album")),
                art_url: Some(format!("/v1/release-groups/{mbid}/art")),
                album_mbid: None,
                available: None,
                artists: Vec::new(),
                artist_credit: None,
                explicit: None,
                mbid,
            }
        }
        _ => {
            let release: Option<String> = row.try_get("release_mbid")?;
            let artist_mbid: Option<String> = row.try_get("artist_mbid")?;
            let Credit {
                artists,
                artist_credit,
            } = Credit::single(artist_mbid.as_deref(), artist.as_deref());
            Suggestion {
                kind: Kind::Track,
                title: row.try_get("title")?,
                subtitle: with_artist("Song"),
                art_url: release.as_deref().and_then(release_art_path),
                album_mbid: row.try_get("group_mbid")?,
                available: Some(false),
                artists,
                artist_credit,
                explicit: None,
                mbid,
            }
        }
    })
}

fn count(items: &[Suggestion], kind: Kind) -> usize {
    items.iter().filter(|s| s.kind == kind).count()
}

/// The catalogue part for `query`: up to 3 artists, 3 albums and 8 tracks.
pub(crate) async fn suggest_mirror(
    db: &impl PgQuery,
    query: &SuggestQuery,
    only: Option<&[String]>,
) -> Result<Vec<Suggestion>, StoreError> {
    let (q, literal) = (&query.q, query.literal_prefix_len());
    // One literal character (or none, a bare `%`) would read most of every view.
    if literal < 2 {
        return Ok(Vec::new());
    }
    let pattern = query.like_pattern();
    let only = match only {
        Some(recordings) => Some(Only::read(db, recordings).await?),
        None => None,
    };
    let artists = only.as_ref().map(|o| o.artists.as_slice());
    let groups = only.as_ref().map(|o| o.groups.as_slice());
    let recordings = only.as_ref().map(|o| o.recordings.as_slice());
    let rows = db
        .query_typed(
            PREFIX_SQL,
            &[
                (q, Type::TEXT),
                (&pattern, Type::TEXT),
                (&literal, Type::INT4),
                (&artists, Type::TEXT_ARRAY),
                (&groups, Type::TEXT_ARRAY),
                (&recordings, Type::TEXT_ARRAY),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    let mut found: Vec<Suggestion> = rows
        .iter()
        .map(suggestion)
        .collect::<Result<_, _>>()
        .map_err(|_| StoreError)?;
    if q.contains(' ')
        && q.chars().count() >= 4
        && count(&found, Kind::Album) + count(&found, Kind::Track) == 0
    {
        let rows = db
            .query_typed(FILL_SQL, &[(q, Type::TEXT), (&groups, Type::TEXT_ARRAY)])
            .await
            .map_err(|_| StoreError)?;
        for row in &rows {
            found.push(suggestion(row).map_err(|_| StoreError)?);
        }
    }
    Ok(found)
}

/// Mark each track playable or not and list artists, albums, then tracks
/// (the caller's playable ones first), at most [`SUGGEST_LIMIT`].
pub fn compose(found: Vec<Suggestion>, available: &crate::catalogue::Playable) -> Vec<Suggestion> {
    let part = |kind| found.iter().filter(move |s| s.kind == kind).cloned();
    let (playable, rest): (Vec<_>, Vec<_>) = part(Kind::Track)
        .map(|s| Suggestion {
            available: Some(available.contains(&s.mbid)),
            ..s
        })
        .partition(|s| s.available == Some(true));
    part(Kind::Artist)
        .chain(part(Kind::Album))
        .chain(playable)
        .chain(rest)
        .take(SUGGEST_LIMIT)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_is_two_to_fifty_characters_and_lowered() {
        fn q(raw: &str) -> Option<String> {
            parse_suggest_query(raw).map(|p| p.q)
        }
        assert_eq!(q("q=%20Tayl%20%20Swift"), Some("tayl swift".into()));
        assert_eq!(q("q=t"), None);
        assert_eq!(q(&format!("q={}", "a".repeat(51))), None);
        assert_eq!(
            q(&format!("q={}", "a".repeat(50))).map(|q| q.len()),
            Some(50)
        );
        let pattern = |q: &str| parse_suggest_query(q).unwrap().like_pattern();
        assert_eq!(pattern("q=Anti-H"), "anti_h%");
        assert_eq!(pattern("q=short%20n%27%20sw"), "short n_ sw%");
        assert_eq!(q("q=%27%27%27%27t"), Some("t".into()));
        assert_eq!(q("q=....The"), Some("the".into()));
        assert_eq!(pattern("q=%27til"), "til%");
        let literal = |q: &str| parse_suggest_query(q).unwrap().literal_prefix_len();
        assert_eq!(literal("q=a...."), 1);
        assert_eq!(literal("q=the%20b%27s"), 5);
        assert_eq!(literal("q=Anti-H"), 4);
        for bad in ["q=ab&limit=3", "q=ab&q=cd", "q=a%00b", ""] {
            assert_eq!(q(bad), None, "{bad}");
        }
    }
}
