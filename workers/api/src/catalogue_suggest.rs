use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error, Row};

use crate::{
    catalogue::release_art_path,
    catalogue_credit::{Credit, Credited, CreditedArtist},
    catalogue_search::{playable_copy, OtherPrint, TrackHit},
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

// Artist and album prefixes, including single-release albums omitted by the search
// view. Tracks use catalogue_search's edition selection in the same snapshot.
const PREFIX_SQL: &str = "\
(WITH o AS MATERIALIZED (SELECT mark || split_part(replace($2, '%', '_'), '_', 1) AS low, \
   repeat('_', length(mark)) || $2 AS pattern, '^' || repeat('.', length(mark)) || $4 AS exact \
 FROM unnest($7::text[]) mark) \
(SELECT 0 AS k, mbid::text AS mbid, name AS title, NULL::text AS artist, NULL::text AS note, (CASE WHEN cardinality($7) = 0 AND lower(name) = $1 THEN 1.0 ELSE similarity(name, $1) END) + 0.3 * ln(1 + releases) AS score, name AS sort_name \
 FROM (SELECT mbid, name, releases FROM mb_search_artist \
       WHERE lower(name) LIKE $2 AND ($4::text IS NULL OR name ~* ('^' || $4)) \
  UNION ALL SELECT a.* FROM o CROSS JOIN LATERAL (SELECT mbid, name, releases FROM mb_search_artist \
    WHERE lower(name) ~>=~ o.low AND lower(name) ~<~ (o.low || chr(1114111)) \
      AND lower(name) LIKE o.pattern AND (o.exact IS NULL OR name ~* o.exact) \
    ORDER BY similarity(name, $1) + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $5) a) s \
 ORDER BY score DESC, name, mbid LIMIT $5) \
UNION ALL (SELECT 1, mbid::text, name, artist_name, type, (CASE WHEN cardinality($7) = 0 AND lower(name) = $1 THEN 1.0 ELSE similarity(name, $1) END) + 0.3 * ln(1 + releases) AS score, name AS sort_name \
 FROM (SELECT mbid, name, artist_name, type, releases FROM mb_search_album \
       WHERE lower(name) LIKE $2 AND ($4::text IS NULL OR name ~* ('^' || $4)) \
  UNION ALL SELECT a.* FROM o CROSS JOIN LATERAL (SELECT mbid, name, artist_name, type, releases FROM mb_search_album \
    WHERE $3 >= 4 AND lower(name) ~>=~ o.low AND lower(name) ~<~ (o.low || chr(1114111)) \
      AND lower(name) LIKE o.pattern AND (o.exact IS NULL OR name ~* o.exact) \
    ORDER BY similarity(name, $1) + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $6) a \
  UNION ALL SELECT g.mbid, g.name, a.name, g.type, r.releases \
  FROM (SELECT * FROM (SELECT mbid, name, \"type\", artist_mbid FROM mb_release_group \
        WHERE $3 >= 4 AND lower(left(name, 200)) COLLATE \"C\" LIKE $2 \
        ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 300) p \
        WHERE lower(name) LIKE $2 AND ($4::text IS NULL OR name ~* ('^' || $4)) \
        UNION (SELECT x.* FROM o \
        CROSS JOIN LATERAL (SELECT mbid, name, \"type\", artist_mbid FROM mb_release_group \
          WHERE $3 >= 4 AND $4::text IS NULL \
            AND lower(left(name, 200)) COLLATE \"C\" >= o.low \
            AND lower(left(name, 200)) COLLATE \"C\" < o.low || chr(1114111) \
          ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 100) x \
        WHERE lower(x.name) LIKE o.pattern) \
        UNION (WITH RECURSIVE walk AS ( \
          SELECT o.low, hit.k COLLATE \"default\" AS k, \
            substr(hit.k COLLATE \"default\", length(o.low) + 1) !~ '[[:alnum:]]' AS whole \
          FROM o \
          CROSS JOIN LATERAL (SELECT lower(left(name, 200)) COLLATE \"C\" AS k FROM mb_release_group \
            WHERE $3 >= 4 AND $4::text IS NULL AND $2 <> '%' \
              AND lower(left(name, 200)) COLLATE \"C\" >= o.low \
              AND lower(left(name, 200)) COLLATE \"C\" < o.low || chr(1114111) \
            ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 1) hit \
          UNION ALL \
          SELECT w.low, hit.k COLLATE \"default\", \
            substr(hit.k COLLATE \"default\", length(w.low) + 1) !~ '[[:alnum:]]' \
          FROM walk w \
          CROSS JOIN LATERAL (SELECT CASE WHEN w.whole THEN NULL::text[] \
            ELSE regexp_match(substr(w.k, length(w.low) + 1), '^([^[:alnum:]]*)([[:alnum:]])') END AS rm) r \
          CROSS JOIN LATERAL (SELECT CASE \
            WHEN w.whole OR r.rm IS NULL OR ascii(r.rm[2]) >= 1114111 THEN w.k || chr(1) \
            ELSE w.low || r.rm[1] || CASE \
              WHEN ascii(r.rm[2]) BETWEEN 48 AND 57 THEN ':' \
              WHEN ascii(r.rm[2]) BETWEEN 65 AND 90 THEN '[' \
              WHEN ascii(r.rm[2]) BETWEEN 97 AND 122 THEN '{' \
              WHEN ascii(r.rm[2]) BETWEEN 223 AND 246 THEN chr(247) \
              WHEN ascii(r.rm[2]) BETWEEN 248 AND 687 THEN chr(688) \
              WHEN ascii(r.rm[2]) BETWEEN 945 AND 969 THEN chr(970) \
              WHEN ascii(r.rm[2]) BETWEEN 1072 AND 1103 THEN chr(1104) \
              WHEN ascii(r.rm[2]) BETWEEN 1488 AND 1514 THEN chr(1515) \
              WHEN ascii(r.rm[2]) BETWEEN 1569 AND 1594 THEN chr(1595) \
              WHEN ascii(r.rm[2]) BETWEEN 1601 AND 1610 THEN chr(1611) \
              WHEN ascii(r.rm[2]) BETWEEN 2309 AND 2361 THEN chr(2362) \
              WHEN ascii(r.rm[2]) BETWEEN 3585 AND 3630 THEN chr(3631) \
              WHEN ascii(r.rm[2]) BETWEEN 12353 AND 12438 THEN chr(12439) \
              WHEN ascii(r.rm[2]) BETWEEN 12449 AND 12538 THEN chr(12539) \
              WHEN ascii(r.rm[2]) BETWEEN 19968 AND 40959 THEN chr(40960) \
              WHEN ascii(r.rm[2]) BETWEEN 44032 AND 55203 THEN chr(55204) \
              WHEN ascii(r.rm[2]) = 55295 THEN chr(57344) \
              ELSE chr(ascii(r.rm[2]) + 1) \
            END END AS probe) nxt \
          CROSS JOIN LATERAL (SELECT lower(left(name, 200)) COLLATE \"C\" AS k FROM mb_release_group \
            WHERE lower(left(name, 200)) COLLATE \"C\" >= nxt.probe \
              AND lower(left(name, 200)) COLLATE \"C\" < w.low || chr(1114111) \
            ORDER BY lower(left(name, 200)) COLLATE \"C\" LIMIT 1) hit) \
          SELECT g.mbid, g.name, g.\"type\", g.artist_mbid FROM walk w \
          CROSS JOIN LATERAL (SELECT rg.mbid, rg.name, rg.\"type\", rg.artist_mbid FROM mb_release_group rg \
            WHERE lower(left(rg.name, 200)) COLLATE \"C\" = w.k \
              AND substr(lower(rg.name), length(w.low) + 1) !~ '[[:alnum:]]' \
              AND EXISTS (SELECT FROM mb_release r WHERE r.release_group_mbid = rg.mbid) \
              AND NOT EXISTS (SELECT FROM mb_search_album v WHERE v.mbid = rg.mbid) \
            LIMIT 20) g \
          WHERE w.whole LIMIT 100) \
        UNION (SELECT x.* FROM o \
        CROSS JOIN LATERAL (SELECT mbid, name, \"type\", artist_mbid FROM mb_release_group \
          WHERE $3 >= 4 AND $4::text IS NOT NULL \
            AND lower(left(name, 200)) COLLATE \"C\" >= o.low \
            AND lower(left(name, 200)) COLLATE \"C\" < o.low || chr(1114111) \
            AND lower(name) LIKE o.pattern AND name ~* o.exact \
          ORDER BY name ~* (o.exact || '[^[:alnum:]]*$') DESC, \
                   lower(left(name, 200)) COLLATE \"C\" LIMIT 100) x)) g \
  CROSS JOIN LATERAL (SELECT count(*)::integer AS releases FROM mb_release x WHERE x.release_group_mbid = g.mbid) r \
  LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
  WHERE r.releases > 0 AND NOT EXISTS (SELECT FROM mb_search_album v WHERE v.mbid = g.mbid)) s \
 WHERE $3 >= 4 ORDER BY score DESC, name, mbid LIMIT $6))";

const FILL_SQL: &str = "\
SELECT 1 AS k, mbid::text AS mbid, name AS title, artist_name AS artist, type AS note \
 FROM mb_search_album WHERE $1 <% search_text \
 ORDER BY greatest(similarity(search_text, $1), 0.8 * word_similarity($1, search_text)) \
   + 0.3 * ln(1 + releases) DESC, name, mbid LIMIT $2";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestQuery {
    pub q: String,
    /// The marks typed before `q`; empty when marks are all of `q`.
    pub marks: String,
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
    let typed = match crate::catalogue_search::only_marks(&q) {
        true => "",
        false => q.trim_start_matches(|c: char| !c.is_alphanumeric()),
    };
    let (marks, q) = match typed {
        "" => (String::new(), q.to_lowercase()),
        _ => (
            q[..q.len() - typed.len()].to_owned(),
            crate::catalogue_search::searched(typed),
        ),
    };
    Some(SuggestQuery { q, marks, playable })
}

impl SuggestQuery {
    /// Artists, albums and tracks to read: the usual few, or wider for `playable=1`.
    fn rows(&self) -> [i64; 3] {
        let widen = if self.playable { PLAYABLE_WIDEN } else { 1 };
        let rows = [ARTISTS_SHOWN, ALBUMS_SHOWN, SUGGEST_LIMIT].map(|rows| rows * widen);
        rows.map(|rows| i64::try_from(rows).unwrap_or(i64::MAX))
    }

    fn literal_prefix_len(&self) -> i32 {
        // Marks alone are read as typed, and few titles start with two of them.
        if crate::catalogue_search::only_marks(&self.q) {
            return i32::MAX;
        }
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
    pub release_mbid: Option<String>,
    /// Disc and track on `release_mbid` of a row found by that edition's own title.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub position: Option<(i16, i16)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) other_prints: Vec<OtherPrint>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub available: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub explicit: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub artists: Vec<CreditedArtist>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub artist_credit: Option<String>,
}

impl Suggestion {
    pub fn is_playable(&self, playable: &crate::catalogue::Playable) -> bool {
        playable_copy(
            playable,
            &self.mbid,
            self.release_mbid.as_deref(),
            self.position,
            &self.other_prints,
        )
        .is_some()
    }

    fn set_playable(&mut self, playable: &crate::catalogue::Playable) {
        let others = std::mem::take(&mut self.other_prints);
        let selected = playable_copy(
            playable,
            &self.mbid,
            self.release_mbid.as_deref(),
            self.position,
            &others,
        );
        self.available = Some(selected.is_some());
        if let Some((_, Some(print))) = selected {
            self.release_mbid = Some(print.release_mbid.clone());
            self.art_url = release_art_path(&print.release_mbid);
            self.album_mbid.clone_from(&print.group_mbid);
            self.position = Some(print.position);
        }
    }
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
            release_mbid: None,
            position: None,
            other_prints: Vec::new(),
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
                release_mbid: None,
                position: None,
                other_prints: Vec::new(),
                available: None,
                artists: Vec::new(),
                artist_credit: None,
                explicit: None,
                mbid,
            }
        }
        _ => unreachable!("artist and album query returns only those two kinds"),
    })
}

fn track_suggestion((hit, album_mbid): (TrackHit, Option<String>)) -> Suggestion {
    Suggestion {
        kind: Kind::Track,
        mbid: hit.mbid,
        title: hit.title,
        subtitle: match hit.artist.as_deref().filter(|a| !a.is_empty()) {
            Some(artist) => format!("Song · {artist}"),
            None => "Song".into(),
        },
        art_url: hit.art_url,
        album_mbid,
        release_mbid: hit.release_mbid,
        position: hit.position,
        other_prints: hit.other_prints,
        available: Some(false),
        artists: hit.artists,
        artist_credit: hit.artist_credit,
        explicit: None,
    }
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
    let marks = crate::catalogue_search::only_marks(q);
    let openings = match marks {
        true => Vec::new(),
        false => crate::catalogue_search::openings(&query.marks),
    };
    let prefixes = async {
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
                        PREFIX_SQL,
                        &[
                            (text, Type::TEXT),
                            (&pattern, Type::TEXT),
                            (&literal, Type::INT4),
                            (&exact, Type::TEXT),
                            (&artists, Type::INT8),
                            (&albums, Type::INT8),
                            (&openings, Type::TEXT_ARRAY),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?,
                );
            }
        }
        if reads == 1 {
            rows.iter()
                .map(suggestion)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| StoreError)
        } else {
            crate::catalogue_search::ranked(db, rows, suggestion, |s| s.kind as u8)
                .await
                .map_err(|_| StoreError)
        }
    };
    let songs = async {
        if literal < 5 {
            return Ok(Vec::new());
        }
        let text = format!("{}{}", query.marks, q);
        let limit = usize::try_from(tracks).map_err(|_| StoreError)?;
        crate::catalogue_search::suggested_tracks(db, text, limit).await
    };
    let (mut found, songs) = futures_util::future::try_join(prefixes, songs).await?;
    found.extend(songs.into_iter().map(track_suggestion));
    limit_kinds(&mut found, [artists, albums, tracks]);
    if !marks
        && q.contains(' ')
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
        .map(|mut s| {
            s.set_playable(available);
            s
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
                marks: String::new(),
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
            release_mbid: None,
            position: None,
            other_prints: Vec::new(),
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
    fn edition_suggestion_checks_release_and_position_and_round_trips_cache() {
        use crate::catalogue::{Audio, Playable};
        let make = |release: Option<&str>, pos: Option<(i16, i16)>| Suggestion {
            kind: Kind::Track,
            mbid: "rec-1".into(),
            title: "#Zzsignal (Acoustic)".into(),
            subtitle: "Song".into(),
            art_url: release.map(|r| format!("/v1/releases/{r}/art")),
            album_mbid: Some("grp-1".into()),
            release_mbid: release.map(str::to_owned),
            position: pos,
            other_prints: Vec::new(),
            available: Some(false),
            artists: Vec::new(),
            artist_credit: None,
            explicit: None,
        };
        let with_copy = |rel: &str, pos: (i16, i16), tid: &str| {
            let mut p = Playable::default();
            p.add(
                "rec-1".into(),
                Audio {
                    release: Some(rel.into()),
                    track_id: Some(tid.into()),
                    position: Some(pos),
                },
            );
            p
        };
        let ed = make(Some("r1"), Some((1, 1)));
        let json = serde_json::to_string(&ed).unwrap();
        let cached: Suggestion = serde_json::from_str(&json).unwrap();
        assert_eq!(cached.release_mbid.as_deref(), Some("r1"));
        assert_eq!(cached.position, Some((1, 1)));

        let wrong_rel = with_copy("r2", (1, 1), "other");
        let wrong_pos = with_copy("r1", (2, 1), "wrong-pos");
        let exact = with_copy("r1", (1, 1), "canon");
        assert!(!cached.is_playable(&wrong_rel));
        assert!(!cached.is_playable(&wrong_pos));
        assert!(cached.is_playable(&exact));
        assert_eq!(
            compose(vec![cached.clone()], &wrong_rel)[0].available,
            Some(false)
        );
        assert_eq!(
            compose(vec![cached.clone()], &wrong_pos)[0].available,
            Some(false)
        );
        assert_eq!(
            compose(vec![cached.clone()], &exact)[0].available,
            Some(true)
        );

        // A second edition prints the same title, but at a different position.
        // The shared cache must serve either listener without carrying over the choice.
        let mut repeated = cached;
        repeated.other_prints.push(OtherPrint {
            release_mbid: "r2".into(),
            position: (2, 1),
            release: Some("Other release".into()),
            year: Some(2001),
            group_mbid: Some("grp-2".into()),
        });
        let json = serde_json::to_string(&repeated).unwrap();
        let repeated: Suggestion = serde_json::from_str(&json).unwrap();
        assert!(!repeated.is_playable(&wrong_rel));
        assert!(!repeated.is_playable(&wrong_pos));
        let alternate = with_copy("r2", (2, 1), "alternate");
        assert!(repeated.is_playable(&alternate));
        let shown = compose(vec![repeated.clone()], &alternate);
        assert_eq!(shown[0].release_mbid.as_deref(), Some("r2"));
        assert_eq!(shown[0].position, Some((2, 1)));
        assert_eq!(shown[0].album_mbid.as_deref(), Some("grp-2"));
        assert!(shown[0].other_prints.is_empty());
        let shown = compose(vec![repeated], &exact);
        assert_eq!(shown[0].release_mbid.as_deref(), Some("r1"));
        assert_eq!(shown[0].position, Some((1, 1)));

        let plain = make(Some("r1"), None);
        assert!(plain.is_playable(&wrong_rel));
        assert_eq!(compose(vec![plain], &wrong_rel)[0].available, Some(true));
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
        // Marks alone are kept, and read as typed.
        assert_eq!(pattern("q=!!!"), "!!!%");
        assert_eq!(pattern("q=%25_"), "\\%\\_%");
        let openings = |q: &str| {
            let query = parse_suggest_query(q).unwrap();
            crate::catalogue_search::openings(&query.marks)
        };
        assert_eq!(openings("q=%23selfie"), ["#", "＃"]);
        assert!(openings("q=selfie").contains(&"“".to_owned()));
        let dotted = parse_suggest_query("q=%23%C4%B0zmir").unwrap();
        assert_eq!((dotted.marks.as_str(), dotted.q.as_str()), ("#", "İzmir"));
        assert_eq!(pattern("q=%23%C4%B0zmir"), "i%zmir%");
        for bad in ["q=ab&limit=3", "q=ab&q=cd", "q=a%00b", ""] {
            assert_eq!(q(bad), None, "{bad}");
        }
    }
}
