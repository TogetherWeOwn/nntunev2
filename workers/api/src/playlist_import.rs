//! Match artist, album and title automatically only for a unique edition and position.
//! Different releases or repeated positions may have different audio even when all names
//! match. Leave those choices to the member.

use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error};

use crate::{
    catalogue::{display_title, display_title_join, Playable},
    member_playlists::Place,
    postgres::PgQuery,
    request_fulfilment::{artist_pattern, title_key_sql},
};

/// Rows one preview request may ask about.
pub const MAX_ROWS: usize = 50;
const MAX_CHOICES: i64 = 12;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Names {
    pub title: String,
    pub artist: String,
    pub album: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub track_mbid: String,
    pub release_mbid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<i16>,
    pub duration_ms: Option<i32>,
    pub track_count: i32,
    pub disc_count: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition_label: Option<String>,
    #[serde(skip)]
    exact: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Match {
    Matched,
    Uncertain,
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub r#match: Match,
    pub choices: Vec<Choice>,
}

impl From<Vec<Choice>> for Row {
    fn from(choices: Vec<Choice>) -> Self {
        let r#match = match &choices[..] {
            [] => Match::NotFound,
            [only] if only.exact => Match::Matched,
            _ => Match::Uncertain,
        };
        Self { r#match, choices }
    }
}

impl Choice {
    pub fn set_playable(&mut self, available: &Playable) {
        let place = self.place.map(|p| (p.medium_no, p.track_no));
        self.available = available.copies(&self.track_mbid).iter().any(|copy| {
            copy.release.as_deref() == Some(&self.release_mbid)
                && place.is_none_or(|at| copy.position == Some(at))
        });
    }
}

/// `title` without its edition label and its "(feat. …)" credit.
fn base_title(title: &str) -> String {
    let bare = nntune_music_source::without_edition(title);
    let lower = bare.to_ascii_lowercase();
    let credit = ["(feat", "[feat", "(with ", "[with ", " feat. ", " ft. "];
    match credit.iter().filter_map(|mark| lower.find(mark)).min() {
        Some(at) if at > 0 => bare[..at].trim().to_owned(),
        _ => bare,
    }
}

fn name_pattern(artist: &str) -> String {
    let plain = |name: &str| name.chars().all(char::is_alphanumeric);
    artist_pattern(artist)
        .or_else(|| plain(artist).then(|| artist.to_owned()))
        .unwrap_or_default()
}

// Each artist name is looked up on its own so its pattern reaches the trigram index; `OFFSET 0`
// keeps the planner from folding the lookup into one scan of every artist. The lookup stays
// unordered and unlimited: a LIMIT there makes the planner walk the primary key instead.
const MATCH_SQL: &str = concat!(
    "WITH want AS MATERIALIZED (SELECT w.n, w.pattern, ",
    title_key_sql!("w.artist"),
    " AS artist, ",
    title_key_sql!("w.title"),
    " AS title, ",
    title_key_sql!("w.base"),
    " AS base, ",
    title_key_sql!("w.album"),
    " AS album, ",
    title_key_sql!("w.bare_album"),
    " AS bare_album \
           FROM unnest($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], $6::text[]) \
             WITH ORDINALITY AS w(pattern, artist, title, base, album, bare_album, n)), \
         names AS (SELECT DISTINCT pattern, artist FROM want WHERE pattern <> '' AND artist <> ''), \
         artists AS MATERIALIZED (SELECT names.artist, a.mbid, a.name FROM names \
           CROSS JOIN LATERAL (SELECT a.mbid, a.name FROM mb_artist a \
             WHERE a.name ILIKE names.pattern AND ",
    title_key_sql!("a.name"),
    " = names.artist \
               AND a.mbid <> '89ad4ac3-39f7-470e-963a-56509c546377'::uuid OFFSET 0) a), \
         releases AS MATERIALIZED (SELECT artists.artist, artists.name, r.mbid, r.year, \
             r.release_group_mbid AS gid, ",
    title_key_sql!("r.title"),
    " AS title, \
             row_number() OVER (PARTITION BY artists.artist ORDER BY r.mbid) AS nth \
           FROM artists JOIN mb_release r ON r.artist_mbid = artists.mbid \
           WHERE r.release_group_mbid IS NOT NULL), \
         exact AS MATERIALIZED (SELECT DISTINCT w.n, rel.name, rel.gid, rel.mbid AS release, \
             rec.mbid AS recording \
           FROM want w JOIN releases rel ON rel.artist = w.artist AND rel.title = w.album \
           JOIN mb_track t ON t.release_mbid = rel.mbid \
           JOIN mb_recording rec ON rec.mbid = t.recording_mbid AND ",
    title_key_sql!("rec.title"),
    " = w.title \
           WHERE w.album <> '' AND w.title <> ''), \
         loose AS (SELECT DISTINCT w.n, rel.name, rel.gid, rel.mbid AS release, \
             rec.mbid AS recording, rel.title = w.bare_album AS near, rel.year \
           FROM want w JOIN releases rel ON rel.artist = w.artist AND rel.nth <= 1000 \
           JOIN mb_track t ON t.release_mbid = rel.mbid \
           JOIN mb_recording rec ON rec.mbid = t.recording_mbid AND ",
    title_key_sql!("rec.title"),
    " IN (w.title, w.base) \
           WHERE w.title <> '' AND NOT EXISTS (SELECT 1 FROM exact WHERE exact.n = w.n)), \
         hits AS MATERIALIZED (SELECT n, name, gid, release, recording, true AS exact, true AS near \
             FROM exact \
           UNION ALL SELECT n, name, gid, release, recording, false, near FROM (SELECT loose.*, \
               row_number() OVER (PARTITION BY n ORDER BY near DESC, year NULLS LAST, release) AS k \
             FROM loose) l WHERE k <= 40), \
         rel AS (SELECT r.release_group_mbid AS gid, r.mbid, r.title, r.year, \
             lower(btrim(to_jsonb(r)->>'disambiguation')) AS label, \
             count(*)::int AS track_count, count(DISTINCT t.medium_no)::int AS disc_count \
           FROM mb_release r JOIN mb_track t ON t.release_mbid = r.mbid \
           WHERE r.release_group_mbid IN (SELECT gid FROM hits) \
           GROUP BY r.release_group_mbid, r.mbid, r.title, r.year), \
         choice AS (SELECT DISTINCT h.n, h.exact, h.near, h.recording, h.name, rel.*, \
             dense_rank() OVER (PARTITION BY h.n ORDER BY h.near DESC, rel.year NULLS LAST, \
               rel.title, rel.mbid, h.recording) AS k \
           FROM hits h JOIN rel ON rel.mbid = h.release) \
         SELECT c.n, c.exact, c.recording::text AS track_mbid, c.name AS artist, c.title AS album, \
           c.year, c.track_count, c.disc_count, c.mbid::text AS release_mbid, info.country::text AS country, \
           CASE WHEN c.label IN ('clean', 'clean version') THEN 'clean' \
                WHEN c.label IN ('explicit', 'explicit version') THEN 'explicit' END AS edition_label, ",
    display_title!(),
    // A row can match several tracks on one release, even with distinct recording IDs.
    " AS title, rec.duration_ms, \
           CASE WHEN count(*) OVER edition > 1 THEN t.medium_no END AS medium_no, \
           CASE WHEN count(*) OVER edition > 1 THEN t.track_no END AS track_no \
         FROM choice c JOIN mb_recording rec ON rec.mbid = c.recording",
    display_title_join!(),
    " LEFT JOIN mb_release_info info ON info.release_mbid = c.mbid \
           JOIN mb_track t ON t.release_mbid = c.mbid AND t.recording_mbid = c.recording \
         WHERE c.k <= $7 \
         WINDOW edition AS (PARTITION BY c.n, c.mbid) \
         ORDER BY c.n, c.k, t.medium_no, t.track_no",
);

pub async fn choices(db: &impl PgQuery, rows: &[Names]) -> Result<Vec<Vec<Choice>>, Error> {
    let column = |of: fn(&Names) -> String| rows.iter().map(of).collect::<Vec<_>>();
    let bare = |row: &Names| nntune_music_source::without_edition(&row.album);
    let found = db
        .query_typed(
            MATCH_SQL,
            &[
                (&column(|r| name_pattern(&r.artist)), Type::TEXT_ARRAY),
                (&column(|r| r.artist.clone()), Type::TEXT_ARRAY),
                (&column(|r| r.title.clone()), Type::TEXT_ARRAY),
                (&column(|r| base_title(&r.title)), Type::TEXT_ARRAY),
                (&column(|r| r.album.clone()), Type::TEXT_ARRAY),
                (&column(bare), Type::TEXT_ARRAY),
                (&MAX_CHOICES, Type::INT8),
            ],
        )
        .await?;
    let mut choices = vec![Vec::new(); rows.len()];
    for row in &found {
        let n: i64 = row.try_get("n")?;
        let Some(to) = usize::try_from(n - 1).ok().and_then(|n| choices.get_mut(n)) else {
            continue;
        };
        let at: Option<(i16, i16)> =
            Option::zip(row.try_get("medium_no")?, row.try_get("track_no")?);
        to.push(Choice {
            track_mbid: row.try_get("track_mbid")?,
            release_mbid: row.try_get("release_mbid")?,
            place: at.map(|(medium_no, track_no)| Place {
                medium_no,
                track_no,
            }),
            title: row.try_get("title")?,
            artist: row.try_get("artist")?,
            album: row.try_get("album")?,
            year: row.try_get("year")?,
            duration_ms: row.try_get("duration_ms")?,
            track_count: row.try_get("track_count")?,
            disc_count: row.try_get("disc_count")?,
            available: false,
            edition_label: row.try_get("edition_label")?,
            exact: row.try_get("exact")?,
            country: row.try_get("country")?,
        });
    }
    Ok(choices)
}

const ON_RELEASES_SQL: &str = "SELECT NOT EXISTS (SELECT 1 \
       FROM unnest($1::text[], $2::text[], $3::int2[], $4::int2[]) \
         AS s(recording, release, medium_no, track_no) \
       WHERE (SELECT count(*) FROM mb_track t JOIN mb_release r ON r.mbid = t.release_mbid \
         WHERE t.release_mbid = s.release::uuid AND t.recording_mbid = s.recording::uuid \
           AND r.release_group_mbid IS NOT NULL \
           AND (s.medium_no IS NULL OR (t.medium_no, t.track_no) = (s.medium_no, s.track_no))) <> 1)";

/// Whether the catalogue lists every recording on the release paired with it, at its place.
/// A song without a place must be one the release lists once: anything else would be a guess.
pub async fn on_releases(
    db: &impl PgQuery,
    songs: &[(String, String, Option<Place>)],
) -> Result<bool, Error> {
    let recordings: Vec<&str> = songs.iter().map(|(r, _, _)| r.as_str()).collect();
    let releases: Vec<&str> = songs.iter().map(|(_, r, _)| r.as_str()).collect();
    let discs: Vec<Option<i16>> = songs
        .iter()
        .map(|(_, _, p)| p.map(|p| p.medium_no))
        .collect();
    let numbers: Vec<Option<i16>> = songs
        .iter()
        .map(|(_, _, p)| p.map(|p| p.track_no))
        .collect();
    let args: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 4] = [
        (&recordings, Type::TEXT_ARRAY),
        (&releases, Type::TEXT_ARRAY),
        (&discs, Type::INT2_ARRAY),
        (&numbers, Type::INT2_ARRAY),
    ];
    db.query_typed_one(ON_RELEASES_SQL, &args).await?.try_get(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_title_drops_labels_and_credits_but_keeps_the_name() {
        for (title, base) in [
            ("Low Tide - 2011 Remaster", "Low Tide"),
            ("Low Tide (Clean)", "Low Tide"),
            ("Low Tide (feat. Someone)", "Low Tide"),
            ("Écho ft. Someone", "Écho"),
            ("(With) Nobody", "(With) Nobody"),
            ("Low Tide (Live)", "Low Tide (Live)"),
        ] {
            assert_eq!(base_title(title), base, "{title}");
        }
    }
}
