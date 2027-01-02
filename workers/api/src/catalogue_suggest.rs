use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error, Row};

use crate::{
    catalogue::release_art_path,
    catalogue_credit::{Credit, Credited, CreditedArtist},
    handlers::StoreError,
    postgres::{MirrorQuery, PgQuery},
};

pub const SUGGEST_LIMIT: usize = 8;
pub const ARTISTS_SHOWN: usize = 3;
const ALBUMS_SHOWN: usize = 3;
/// `playable=1` reads this many times as many rows of each kind, so a playable row ranked past
/// the usual few is still found; the answer is then cut back to the usual few.
const PLAYABLE_WIDEN: usize = 3;
pub const PLAYABLE_ARTISTS: usize = ARTISTS_SHOWN * PLAYABLE_WIDEN;

// The prefix index also finds single-release albums omitted by the search view.
// When the mirror confirms edition titles, `mb_search_edition` can add one
// edition per otherwise missing recording, preferring its own release.
const PREFIX_SQL: &str = "\
(SELECT 0 AS k, mbid::text AS mbid, name AS title, NULL::text AS artist, NULL::text AS note, \
   NULL::text AS release_mbid, NULL::text AS group_mbid, NULL::text AS artist_mbid, similarity(name, $1) + 0.3 * ln(1 + releases) AS score, name AS sort_name \
 FROM mb_search_artist WHERE lower(name) LIKE $2 AND ($4::text IS NULL OR name ~* ('^' || $4)) \
 ORDER BY score DESC, name, mbid LIMIT $5) \
UNION ALL (SELECT 1, mbid::text, name, artist_name, type, NULL, NULL, NULL, similarity(name, $1) + 0.3 * ln(1 + releases) AS score, name AS sort_name \
 FROM (SELECT mbid, name, artist_name, type, releases FROM mb_search_album \
  UNION ALL SELECT g.mbid, g.name, a.name, g.type, r.releases \
  FROM (SELECT mbid, name, \"type\", artist_mbid FROM mb_release_group \
        WHERE $3 >= 4 AND lower(left(name, 200)) COLLATE \"C\" LIKE $2 \
        ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 300) g \
  CROSS JOIN LATERAL (SELECT count(*)::integer AS releases FROM mb_release x WHERE x.release_group_mbid = g.mbid) r \
  LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
  WHERE r.releases > 0 AND NOT EXISTS (SELECT FROM mb_search_album v WHERE v.mbid = g.mbid)) s \
 WHERE $3 >= 4 AND lower(name) LIKE $2 AND ($4::text IS NULL OR name ~* ('^' || $4)) \
 ORDER BY score DESC, name, mbid LIMIT $6) \
UNION ALL (SELECT 2, t.mbid::text, coalesce(/* titles:begin */to_jsonb(printed) ->> 'title', /* titles:end */t.title), \
   t.artist_name, NULL, \
   t.release_mbid::text, t.release_group_mbid::text, t.artist_mbid::text, t.score, t.title FROM ( \
 (SELECT s.mbid, coalesce(d.title, s.title) AS title, s.artist_name, s.release_mbid, s.release_group_mbid, \
    s.artist_mbid, similarity(s.title, $1) + 0.3 * ln(1 + s.pop) AS score, NULL::text AS edition \
  FROM mb_search_track s LEFT JOIN public.mb_recording_display_title d ON d.recording_mbid = s.mbid \
  WHERE $3 >= 5 AND lower(s.title) LIKE $2 AND ($4::text IS NULL OR s.title ~* ('^' || $4)) \
  ORDER BY score DESC, s.title, s.mbid LIMIT $7) \
 UNION ALL \
 (SELECT s.mbid, d.title, s.artist_name, s.release_mbid, s.release_group_mbid, s.artist_mbid, \
    similarity(d.title, $1) + 0.3 * ln(1 + s.pop) AS score, NULL \
  FROM public.mb_recording_display_title d JOIN mb_search_track s ON s.mbid = d.recording_mbid \
  WHERE $3 >= 5 AND lower(d.title) LIKE $2 AND ($4::text IS NULL OR d.title ~* ('^' || $4)) \
    AND NOT (lower(s.title) LIKE $2 AND ($4::text IS NULL OR s.title ~* ('^' || $4))) \
  ORDER BY score DESC, d.title, s.mbid LIMIT $7) \
 /* titles:begin *//* editions:begin */ UNION ALL \
 (SELECT * FROM (SELECT DISTINCT ON (e.mbid) e.mbid, e.title, e.artist_name, e.release_mbid, \
    r.release_group_mbid, e.artist_mbid, similarity(e.title, $1) + 0.3 * ln(1 + e.pop) AS score, e.title AS edition \
  FROM (SELECT p.release_mbid, p.title, s.mbid, s.artist_name, s.artist_mbid, s.pop, s.release_mbid AS canonical \
        FROM mb_search_edition p JOIN mb_search_track s ON s.mbid = p.recording_mbid \
        LEFT JOIN public.mb_recording_display_title d ON d.recording_mbid = s.mbid \
        WHERE $3 >= 5 AND lower(p.title) LIKE $2 AND ($4::text IS NULL OR p.title ~* ('^' || $4)) \
          AND NOT coalesce(lower(s.title) LIKE $2 AND ($4::text IS NULL OR s.title ~* ('^' || $4)), false) \
          AND NOT coalesce(lower(d.title) LIKE $2 AND ($4::text IS NULL OR d.title ~* ('^' || $4)), false) \
        ORDER BY lower(p.title) LIMIT 300) e \
  JOIN mb_release r ON r.mbid = e.release_mbid \
  ORDER BY e.mbid, e.release_mbid = e.canonical DESC, e.release_mbid, e.title) x \
  ORDER BY score DESC, title, mbid LIMIT $7) /* editions:end *//* titles:end */) t \
 LEFT JOIN LATERAL (SELECT * FROM mb_track p WHERE p.release_mbid = t.release_mbid \
   AND p.recording_mbid = t.mbid ORDER BY coalesce(to_jsonb(p) ->> 'title' = t.edition, false) DESC, \
   p.medium_no, p.track_no LIMIT 1) printed ON true \
 ORDER BY t.score DESC, t.title, t.mbid LIMIT $7)";

const FILL_SQL: &str = "\
SELECT 1 AS k, mbid::text AS mbid, name AS title, artist_name AS artist, type AS note \
 FROM mb_search_album WHERE $1 <% search_text \
 ORDER BY greatest(similarity(search_text, $1), 0.8 * word_similarity($1, search_text)) \
   + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $2";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestQuery {
    pub q: String,
    pub playable: bool,
}

pub fn parse_suggest_query(raw: &str) -> Option<SuggestQuery> {
    let (mut q, mut playable) = (None, false);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "q" if q.is_none() => q = Some(crate::catalogue_search::typed(&value)),
            "playable" if !playable && value == "1" => playable = true,
            _ => return None,
        }
    }
    let q = q.filter(|q| (2..=50).contains(&q.chars().count()) && !q.contains(char::is_control))?;
    let q = crate::catalogue_search::searched(&q);
    Some(SuggestQuery { q, playable })
}

impl SuggestQuery {
    /// Artists, albums and tracks to read: the usual few, or wider for `playable=1`.
    fn rows(&self) -> [i64; 3] {
        let widen = if self.playable { PLAYABLE_WIDEN } else { 1 };
        let rows = [ARTISTS_SHOWN, ALBUMS_SHOWN, SUGGEST_LIMIT].map(|rows| rows * widen);
        rows.map(|rows| i64::try_from(rows).unwrap_or(i64::MAX))
    }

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
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub album_mbid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub explicit: Option<bool>,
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

pub(crate) async fn suggest_mirror(
    db: &impl PgQuery,
    query: &SuggestQuery,
) -> Result<Vec<Suggestion>, StoreError> {
    let (q, literal) = (&query.q, query.literal_prefix_len());
    if literal < 2 {
        return Ok(Vec::new());
    }
    let [artists, albums, tracks] = query.rows();
    static PREFIX: [std::sync::OnceLock<String>; 2] = [const { std::sync::OnceLock::new() }; 2];
    let editions = crate::catalogue_search::Editions::read(db).await?;
    let statement = editions.statement(&PREFIX, PREFIX_SQL);
    use unicode_normalization::UnicodeNormalization;
    let other: String = q.nfd().collect();
    let mut reads = 0;
    let mut rows = Vec::new();
    for text in std::iter::once(q).chain((&other != q).then_some(&other)) {
        let exact = crate::catalogue_search::exact_pattern(text);
        for prefix in crate::catalogue_search::prefixes(text) {
            reads += 1;
            let pattern = format!("{prefix}%");
            rows.extend(
                db.query_with_overlays(
                    statement,
                    &[
                        (text, Type::TEXT),
                        (&pattern, Type::TEXT),
                        (&literal, Type::INT4),
                        (&exact, Type::TEXT),
                        (&artists, Type::INT8),
                        (&albums, Type::INT8),
                        (&tracks, Type::INT8),
                    ],
                )
                .await
                .map_err(|_| StoreError)?,
            );
        }
    }
    let mut found = if reads == 1 {
        rows.iter().map(suggestion).collect::<Result<Vec<_>, _>>()
    } else {
        crate::catalogue_search::ranked(db, rows, suggestion, |s| s.kind as u8).await
    }
    .map_err(|_| StoreError)?;
    limit_kinds(&mut found, [artists, albums, tracks]);
    if q.contains(' ')
        && q.chars().count() >= 4
        && count(&found, Kind::Album) + count(&found, Kind::Track) == 0
    {
        let rows = db
            .query_typed(FILL_SQL, &[(q, Type::TEXT), (&albums, Type::INT8)])
            .await
            .map_err(|_| StoreError)?;
        for row in &rows {
            found.push(suggestion(row).map_err(|_| StoreError)?);
        }
    }
    Ok(found)
}

/// Cut a wide `playable=1` read back to the usual few of each kind, best ranked first.
pub fn trim(found: &mut Vec<Suggestion>) {
    limit_kinds(
        found,
        [ARTISTS_SHOWN, ALBUMS_SHOWN, SUGGEST_LIMIT].map(|n| n as i64),
    );
}

fn limit_kinds(found: &mut Vec<Suggestion>, [artists, albums, tracks]: [i64; 3]) {
    let mut seen = [0; 3];
    found.retain(|s| {
        let (n, most) = match s.kind {
            Kind::Artist => (&mut seen[0], artists),
            Kind::Album => (&mut seen[1], albums),
            Kind::Track => (&mut seen[2], tracks),
        };
        *n += 1;
        *n <= most
    });
}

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
    fn playable_reads_wider_and_is_cut_back_to_the_usual_few() {
        let rows = |playable| {
            SuggestQuery {
                q: "ab".into(),
                playable,
            }
            .rows()
        };
        assert_eq!((rows(false), rows(true)), ([3, 3, 8], [9, 9, 24]));
        let row = |kind, n: usize| Suggestion {
            kind,
            mbid: n.to_string(),
            title: String::new(),
            subtitle: String::new(),
            art_url: None,
            album_mbid: None,
            available: None,
            artists: Vec::new(),
            artist_credit: None,
            explicit: None,
        };
        let mut found: Vec<_> = (0..9)
            .map(|n| row(Kind::Artist, n))
            .chain((0..9).map(|n| row(Kind::Album, n)))
            .chain((0..24).map(|n| row(Kind::Track, n)))
            .collect();
        trim(&mut found);
        assert_eq!(
            (
                count(&found, Kind::Artist),
                count(&found, Kind::Album),
                count(&found, Kind::Track)
            ),
            (3, 3, 8)
        );
        assert_eq!(found[2].mbid, "2");
    }

    #[test]
    fn query_is_two_to_fifty_characters_and_lowered() {
        fn q(raw: &str) -> Option<String> {
            parse_suggest_query(raw).map(|p| p.q)
        }
        assert_eq!(q("q=%20Tayl%20%20Swift"), Some("tayl swift".into()));
        assert_eq!(q("q=De%CC%81ja%CC%80"), Some("déjà".into()));
        assert_eq!(q("q=I%CC%87pekli"), Some("İpekli".into()));
        assert_eq!(q("q=i%CC%87pekli"), Some("i\u{307}pekli".into()));
        assert_eq!(q("q=t"), None);
        assert_eq!(q(&format!("q={}", "a".repeat(51))), None);
        assert_eq!(
            q(&format!("q={}", "a".repeat(50))).map(|q| q.len()),
            Some(50)
        );
        let pattern = |q: &str| {
            let query = parse_suggest_query(q).unwrap();
            format!(
                "{}%",
                crate::catalogue_search::prefixes(&query.q).next().unwrap()
            )
        };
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
