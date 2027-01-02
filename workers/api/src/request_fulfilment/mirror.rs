use std::sync::OnceLock;

use nntune_music_source::{
    match_track, without_edition, JobFile, MatchBasis, MatchOutcome, MbEvidence, MbListedTrack,
    MbRecording, MbTracklist, ReviewReason, SourceTrack,
};
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::Row;

use super::placement::{Claim, Code};
use super::{AlbumMatch, Mirror, StoreError, Target, TargetHints, TargetKind};
use crate::catalogue::is_catalogue_mbid;
use crate::postgres::{MirrorQuery, PgQuery};

#[path = "mirror_compact.rs"]
mod compact;

pub(super) const MAX_RECORDINGS: i64 = 50;

macro_rules! various_artists {
    () => {
        "89ad4ac3-39f7-470e-963a-56509c546377"
    };
}
use various_artists;
const VARIOUS_ARTISTS: &str = various_artists!();

fn isrcs(rec: &str, src: &str) -> String {
    format!(
        "ARRAY(SELECT o.isrc FROM mb_recording_isrc o WHERE o.recording_mbid = {rec} \
         ORDER BY coalesce(o.isrc = {src}, false) DESC, o.isrc LIMIT 20) AS isrcs"
    )
}

pub(super) fn recording_hints_sql() -> String {
    let isrcs = isrcs("rec.mbid", "NULL");
    format!(
        "SELECT rec.title, a.name AS artist_name, {isrcs}, ARRAY(
            SELECT ean FROM (SELECT DISTINCT CASE WHEN b.barcode LIKE '0%' THEN substr(b.barcode, 2) \
              ELSE b.barcode END AS ean, (b.release_mbid = rec.release_mbid) AS own \
              FROM mb_track t JOIN mb_release_barcode b ON b.release_mbid = t.release_mbid \
              WHERE t.recording_mbid = rec.mbid) e ORDER BY own DESC, ean LIMIT 12) AS barcodes \
         FROM mb_recording rec \
         LEFT JOIN mb_release r ON r.mbid = rec.release_mbid \
         LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid WHERE rec.mbid = $1::text::uuid"
    )
}

pub(super) const RELEASE_HINTS_SQL: &str = "SELECT r.title, a.name AS artist_name, ARRAY(
        SELECT i.isrc FROM mb_track t JOIN mb_recording_isrc i USING (recording_mbid)
        WHERE t.release_mbid = r.mbid AND t.medium_no > 0 AND t.track_no > 0
        ORDER BY t.medium_no, t.track_no, i.isrc LIMIT 6
     ) AS isrcs, ARRAY(
        SELECT ean FROM (SELECT CASE WHEN b.barcode LIKE '0%' THEN substr(b.barcode, 2) ELSE b.barcode END AS ean,
            bool_or(b.release_mbid = r.mbid) AS own
          FROM mb_release s JOIN mb_release_barcode b ON b.release_mbid = s.mbid
          WHERE s.mbid = r.mbid OR s.release_group_mbid = r.release_group_mbid
          GROUP BY 1) e ORDER BY own DESC, ean LIMIT 12
     ) AS barcodes FROM mb_release r
     LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid WHERE r.mbid = $1::text::uuid";

const TARGET_CARRIES_SQL: &str = "SELECT 1 FROM mb_recording_isrc i \
     JOIN mb_recording rec ON rec.mbid = i.recording_mbid \
     WHERE rec.mbid = $1::text::uuid AND i.isrc = $2 AND abs(rec.duration_ms - $3) <= $4";

pub(super) fn isrc_sql() -> String {
    let isrcs = isrcs("rec.mbid", "$1");
    format!(
        "SELECT rec.mbid::text AS mbid, rec.title, rec.duration_ms, a.name AS artist_name, \
         {isrcs} FROM mb_recording_isrc i JOIN mb_recording rec ON rec.mbid = i.recording_mbid \
         LEFT JOIN mb_release r ON r.mbid = rec.release_mbid \
         LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
         WHERE i.isrc = $1 ORDER BY rec.mbid LIMIT $2 + 1"
    )
}

// Rust and Postgres `lower` disagree on these characters (U+0130 lowers to `i` plus
// U+0307), so they are translated before lowering.
macro_rules! title_key_sql {
    ($column:literal) => {
        concat!(
            "regexp_replace(lower(translate(",
            $column,
            ", '\u{212A}\u{0130}\u{02BC}\u{0307}', 'Ki')), '[^[:alnum:]]+', '', 'g')"
        )
    };
}
pub(crate) use title_key_sql;
const TITLE_KEY: &str = title_key_sql!("{}");

fn title_key(column: &str) -> String {
    TITLE_KEY.replace("{}", column)
}

macro_rules! whitespace {
    () => {
        "\t\n\u{b}\u{c}\r \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\
     \u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}"
    };
}
use whitespace;
const WHITESPACE: &str = whitespace!();

pub(super) fn artist_title_sql() -> String {
    let (rec_key, src_key) = (title_key("rec.title"), title_key("$2"));
    let isrcs = isrcs("h.mbid", "$4");
    format!(
        "WITH artists AS (SELECT mbid FROM mb_artist WHERE name ILIKE '%' || $1 || '%' \
           AND btrim(name, '{WHITESPACE}') ILIKE $1 \
           AND mbid <> '{VARIOUS_ARTISTS}'::uuid ORDER BY mbid LIMIT 21), \
         releases AS (SELECT r.mbid, r.artist_mbid FROM mb_release r \
           WHERE r.artist_mbid IN (SELECT mbid FROM artists) ORDER BY r.mbid LIMIT 1001), \
         hits AS (SELECT DISTINCT rec.mbid, rec.title, rec.duration_ms, a.name AS artist_name, \
             hr.artist_mbid IS DISTINCT FROM rel.artist_mbid AS foreign_home \
           FROM releases rel JOIN mb_artist a ON a.mbid = rel.artist_mbid \
           JOIN mb_track t ON t.release_mbid = rel.mbid \
           JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
           LEFT JOIN mb_release hr ON hr.mbid = rec.release_mbid \
           WHERE {rec_key} = {src_key} ORDER BY rec.mbid, artist_name LIMIT $3 + 1) \
         SELECT (SELECT count(*) FROM artists) > 20 OR (SELECT count(*) FROM releases) > 1000 \
           OR (SELECT count(*) FROM hits) > $3 \
           OR coalesce((SELECT bool_or(foreign_home) FROM hits), false) AS over, \
           h.mbid::text AS mbid, h.title, h.duration_ms, h.artist_name, {isrcs} \
         FROM (SELECT 1) one LEFT JOIN hits h ON true"
    )
}

fn case_unstable(c: char) -> bool {
    matches!(c, '\u{130}' | '\u{307}' | '\u{212a}')
}

fn folds_to_punctuation(c: char) -> bool {
    matches!(
        c,
        '\'' | '"' | '-' | '\u{2018}' | '\u{2019}' | '\u{02bc}' | '\u{201c}' | '\u{201d}'
    ) || ('\u{2010}'..='\u{2015}').contains(&c)
}

pub(crate) fn artist_pattern(artist: &str) -> Option<String> {
    let (mut out, mut run, mut selective) = (String::new(), 0, false);
    for word in artist.split_whitespace() {
        if !out.is_empty() {
            out.push('%');
        }
        for c in word.chars() {
            let folded = folds_to_punctuation(c);
            let letter = c.is_alphabetic() && !c.is_numeric();
            let indexed = !folded && !case_unstable(c) && (letter || c.is_ascii_digit());
            run = if indexed { run + 1 } else { 0 };
            selective |= run >= 3;
            match c {
                '%' | '_' | '\\' => out.extend(['\\', c]),
                c if case_unstable(c) => out.push('%'),
                c if folded || !(c.is_ascii() || c.is_alphanumeric()) => out.push('_'),
                c => out.push(c),
            }
        }
        run = 0;
    }
    selective.then_some(out)
}

const GROUP_RELEASES: &str =
    "SELECT $2::text::uuid AS mbid UNION (SELECT s.mbid FROM mb_release s \
     WHERE s.release_group_mbid = (SELECT release_group_mbid FROM mb_release \
       WHERE mbid = $2::text::uuid) ORDER BY s.mbid LIMIT 200)";

fn album_at_sql() -> String {
    let [release_key, source_key, bare_key] = ["r.title", "$6", "$9"].map(title_key);
    format!(
        "WITH group_releases AS ({GROUP_RELEASES}) \
         SELECT DISTINCT ON (1) CASE WHEN $1 THEN $2 ELSE r.mbid::text END AS release, \
           rec.mbid::text AS recording \
         FROM mb_track t JOIN mb_release r ON r.mbid = t.release_mbid \
         JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
         JOIN mb_recording_isrc i ON i.recording_mbid = rec.mbid AND i.isrc = $5 \
         WHERE (($1 AND r.mbid IN (SELECT mbid FROM group_releases)) \
             OR (NOT $1 AND rec.mbid = $2::text::uuid AND rec.release_mbid = r.mbid)) \
           AND t.medium_no = $3 AND t.track_no = $4 \
           AND {release_key} <> '' AND {release_key} IN ({source_key}, {bare_key}) \
           AND ($7::int8 IS NULL OR rec.duration_ms IS NULL OR \
                abs(rec.duration_ms::bigint - $7) <= $8) \
         ORDER BY 1, rec.mbid LIMIT 2"
    )
}

// The requested release, with its tracklist, for comparing another pressing.
const EDITION: &str = "edition AS (SELECT e.mbid, e.release_group_mbid, e.year, \
           (SELECT array_agg((medium_no, track_no, recording_mbid) ORDER BY medium_no, track_no) \
             FROM mb_track WHERE release_mbid = e.mbid) AS tracks \
         FROM mb_release e WHERE e.mbid = $2::text::uuid)";

// Another pressing stands for the requested release only when it lists the same
// recordings at the same discs and tracks in the same year. MusicBrainz reuses
// recordings across a remaster, and another disc split is another edition.
const PRESSING: &str = "r.release_group_mbid = e.release_group_mbid AND r.year = e.year \
       AND (SELECT array_agg((x.medium_no, x.track_no, x.recording_mbid) \
             ORDER BY x.medium_no, x.track_no) FROM mb_track x WHERE x.release_mbid = r.mbid) = e.tracks";

// The mirror vouches for its barcodes only while replay keeps them
// (filled_sequence = sequence): not after a load from an older dump, while a refill waits
// for its reconcile, or once older replay code has moved on. No migration adds the column
// yet. Read through to_jsonb, a mirror without it vouches for nothing.
const VOUCHED: &str = "EXISTS (SELECT FROM mb_cc0_refresh_state s \
       WHERE (to_jsonb(s) ->> 'filled_sequence')::int8 = s.sequence)";

// The releases carrying the source's code that list a matching recording at its
// disc and track, the requested release and its pressings as one. A code that
// also names another such edition names neither, so two rows confirm nothing.
fn barcode_at_sql() -> String {
    format!(
        "WITH {EDITION}, carriers AS (SELECT r.mbid, \
           COALESCE($1 AND (r.mbid = e.mbid OR ({PRESSING})), false) AS pressing \
         FROM mb_release_barcode b JOIN mb_release r ON r.mbid = b.release_mbid \
         LEFT JOIN edition e ON true WHERE b.barcode = $5 AND {VOUCHED}) \
     SELECT DISTINCT ON (1) CASE WHEN c.pressing THEN $2 ELSE c.mbid::text END AS release, \
       rec.mbid::text AS recording \
     FROM carriers c JOIN mb_track t ON t.release_mbid = c.mbid \
     JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
     WHERE ($1 OR rec.mbid = $2::text::uuid) \
       AND t.medium_no = $3 AND t.track_no = $4 \
       AND EXISTS (SELECT FROM mb_track y JOIN mb_recording_isrc yi USING (recording_mbid) \
         WHERE y.release_mbid = c.mbid) \
       AND rec.duration_ms IS NOT NULL AND abs(rec.duration_ms::bigint - $6) <= $7 \
       AND ($8::text IS NULL \
         OR NOT EXISTS (SELECT FROM mb_recording_isrc n WHERE n.recording_mbid = rec.mbid) \
         OR EXISTS (SELECT FROM mb_recording_isrc i WHERE i.recording_mbid = rec.mbid AND i.isrc = $8)) \
     ORDER BY 1, rec.mbid LIMIT 2"
    )
}

// The code names another edition of the group: one the requested release does
// not carry it beside, or one beside it that is no pressing of it.
fn group_barcode_sql() -> String {
    format!(
        "WITH {EDITION} SELECT EXISTS (SELECT FROM mb_release_barcode b \
         JOIN mb_release r ON r.mbid = b.release_mbid JOIN edition e ON e.release_group_mbid = r.release_group_mbid \
         WHERE b.barcode = $1 AND r.mbid <> e.mbid \
           AND (NOT EXISTS (SELECT FROM mb_release_barcode WHERE release_mbid = e.mbid AND barcode = $1) \
             OR NOT COALESCE({PRESSING}, false))) AS known"
    )
}

const ALBUM_FILES_SQL: &str = "WITH group_releases AS (\
         SELECT $1::text::uuid AS mbid UNION (SELECT s.mbid FROM mb_release s \
           WHERE s.release_group_mbid = (SELECT release_group_mbid FROM mb_release \
             WHERE mbid = $1::text::uuid) ORDER BY s.mbid LIMIT 200)), \
     expected AS MATERIALIZED (SELECT t.release_mbid, t.medium_no, t.track_no, t.recording_mbid \
         FROM mb_track t JOIN group_releases g ON g.mbid = t.release_mbid \
         WHERE t.medium_no > 0 AND t.track_no > 0), \
     hits AS (SELECT DISTINCT e.release_mbid, e.medium_no::int8 AS disc, e.track_no::int8 AS track \
         FROM expected e \
         JOIN jsonb_to_recordset($2::text::jsonb) f(disc bigint, track bigint, isrc text) \
           ON (e.medium_no, e.track_no) = (f.disc, f.track) \
         WHERE EXISTS (SELECT FROM mb_recording_isrc i \
           WHERE i.recording_mbid = e.recording_mbid AND i.isrc = f.isrc) \
           AND NOT EXISTS (SELECT FROM mb_recording_isrc o \
             WHERE o.isrc = f.isrc AND o.recording_mbid <> e.recording_mbid)) \
     SELECT h.release_mbid::text AS release, array_agg(h.disc ORDER BY h.disc, h.track) AS discs, \
            array_agg(h.track ORDER BY h.disc, h.track) AS tracks, \
            h.release_mbid = $1::text::uuid AS same_edition \
     FROM hits h JOIN (SELECT release_mbid, count(*) AS n FROM expected GROUP BY 1) s \
       USING (release_mbid) \
     GROUP BY h.release_mbid, s.n \
     HAVING count(*) = s.n AND (s.n = $3 OR h.release_mbid = $1::text::uuid) \
     ORDER BY s.n = $3 DESC, h.release_mbid = $1::text::uuid DESC, h.release_mbid LIMIT 1";

const ALBUM_POSITIONS_SQL: &str = "SELECT medium_no::int8 AS disc, track_no::int8 AS track \
     FROM mb_track WHERE release_mbid = $1::text::uuid AND medium_no > 0 AND track_no > 0 \
     ORDER BY 1, 2 LIMIT 201";

/// What each position prints is read with the confirmation it depends on, in
/// one statement, so a checkpoint that moves on alone leaves it out.
const TRACKLIST_SQL: &str = "WITH rel AS (SELECT r.mbid, r.artist_mbid FROM mb_release r \
       WHERE r.mbid = CASE WHEN $1 THEN $2::text::uuid \
         ELSE (SELECT release_mbid FROM mb_recording WHERE mbid = $2::text::uuid) END) \
     SELECT rel.mbid::text AS release, a.name AS album_artist, t.medium_no::int8 AS disc, \
            t.track_no::int8 AS track, rec.mbid::text AS recording, rec.title, rec.duration_ms, \
            coalesce(/* titles:begin */(SELECT t.title FROM mb_cc0_refresh_state s \
              WHERE s.singleton AND s.titles_sequence = s.sequence), /* titles:end */NULL) AS printed \
     FROM rel JOIN mb_track t ON t.release_mbid = rel.mbid \
     JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
     LEFT JOIN mb_artist a ON a.mbid = rel.artist_mbid \
     WHERE t.medium_no > 0 AND t.track_no > 0 \
       AND ($3 OR NOT EXISTS (SELECT FROM mb_track x JOIN mb_recording_isrc i USING (recording_mbid) \
         WHERE x.release_mbid = rel.mbid)) \
     ORDER BY t.medium_no, t.track_no, rec.mbid LIMIT 201";

const ELSEWHERE_SQL: &str = "SELECT DISTINCT ON (rec.mbid) t.medium_no::int8 AS disc, \
            t.track_no::int8 AS track, rec.mbid::text AS recording, rec.title, rec.duration_ms, \
            NULL AS printed \
     FROM mb_release r \
     JOIN mb_release s ON s.release_group_mbid = r.release_group_mbid AND s.mbid <> r.mbid \
     JOIN mb_track t ON t.release_mbid = s.mbid \
     JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
     WHERE r.mbid = $1::text::uuid AND t.medium_no > 0 AND t.track_no > 0 \
       AND NOT EXISTS (SELECT FROM mb_track o \
         WHERE o.release_mbid = r.mbid AND o.recording_mbid = t.recording_mbid) \
     ORDER BY rec.mbid, s.mbid, t.medium_no, t.track_no LIMIT 201";

/// The claimed codes, by their place in the input, that name something else.
const MISNAMED_SQL: &str = "SELECT c.n AS n \
     FROM unnest($1::text[], $2::text[], $3::text[]) WITH ORDINALITY AS c(claim, code, of, n) \
     WHERE CASE c.claim \
       WHEN 'isrc' THEN EXISTS (SELECT FROM mb_recording_isrc i WHERE i.isrc = c.code) \
         AND NOT EXISTS (SELECT FROM mb_recording_isrc i \
           WHERE i.isrc = c.code AND i.recording_mbid = c.of::uuid) \
       ELSE (EXISTS (SELECT FROM mb_release_barcode b WHERE b.release_mbid = c.of::uuid) \
           OR EXISTS (SELECT FROM mb_release_barcode b WHERE b.barcode = c.code)) \
         AND NOT EXISTS (SELECT FROM mb_release_barcode b \
           WHERE b.release_mbid = c.of::uuid AND b.barcode = c.code) END";

const SLOW_QUERY_MS: u64 = 500;

struct Timed<'a> {
    kind: &'static str,
    trace: Option<&'a str>,
    started: u64,
    rows: Option<usize>,
}

impl<'a> Timed<'a> {
    fn new(kind: &'static str, trace: Option<&'a str>) -> Self {
        let started = crate::slow_steps::now_ms();
        Self {
            kind,
            trace,
            started,
            rows: None,
        }
    }
}

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        let ms = crate::slow_steps::now_ms().saturating_sub(self.started);
        if ms < SLOW_QUERY_MS {
            return;
        }
        let fields = serde_json::json!({"kind": self.kind, "ms": ms, "rows": self.rows});
        let trace = crate::logging::resolve_trace_id(self.trace);
        let level = crate::logging::Level::Warn;
        crate::worker_entry::emit_record(level, "api.mirror.slow_query", &trace, fields);
    }
}

pub struct PgMirror<C> {
    client: C,
    trace: Option<String>,
}

type Res<T> = Result<T, StoreError>;
type Param<'a> = (&'a (dyn ToSql + Sync), Type);

type Found = (Vec<MbRecording>, bool);

impl<C: PgQuery> PgMirror<C> {
    pub fn new(client: C) -> Self {
        Self {
            client,
            trace: None,
        }
    }

    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    pub(crate) fn traced(self, trace: &str) -> Self {
        let trace = Some(trace.to_owned());
        Self { trace, ..self }
    }

    async fn rows(
        &self,
        kind: &'static str,
        [row_sql, packed_sql]: [&str; 2],
        params: &[Param<'_>],
    ) -> Res<Vec<Row>> {
        let mut timed = Timed::new(kind, self.trace.as_deref());
        let rows = self
            .client
            .query_mirror(row_sql, packed_sql, params)
            .await
            .map_err(|_| StoreError)?;
        timed.rows = Some(rows.len());
        Ok(rows)
    }

    async fn by_isrc(&self, isrc: &str) -> Res<Found> {
        let params: [Param; 2] = [(&isrc, Type::TEXT), (&MAX_RECORDINGS, Type::INT8)];
        let rows = self
            .rows("isrc", [&isrc_sql(), compact::ISRC], &params)
            .await?;
        let over = rows.len() as i64 > MAX_RECORDINGS;
        Ok((rows.iter().map(recording).collect::<Res<_>>()?, over))
    }

    async fn album_files_by_position(
        &self,
        release: &str,
        files: &[JobFile],
    ) -> Res<Option<AlbumMatch>> {
        let rows = self
            .rows(
                "album_positions",
                [ALBUM_POSITIONS_SQL, compact::ALBUM_POSITIONS],
                &[(&release, Type::TEXT)],
            )
            .await?;
        if rows.is_empty() || rows.len() > 200 {
            return Ok(None);
        }
        let expected = rows.iter().map(position).collect::<Res<Vec<_>>>()?;
        let mut files_at: Vec<_> = files
            .iter()
            .filter_map(|f| f.disc_number.zip(f.track_number))
            .collect();
        files_at.sort_unstable();
        // Positions only nominate the files: each must still be the exact
        // audio approved at its position before it publishes.
        let whole = files_at == expected;
        Ok(whole.then(|| AlbumMatch {
            release_mbid: release.to_owned(),
            positions: expected,
            same_edition: true,
        }))
    }

    /// What a release lists at each position, or `None` when it is not one
    /// release of at most 200 tracks. Unless `with_codes`, a release where
    /// any recording carries a code lists nothing.
    async fn listing(&self, target: &Target, with_codes: bool) -> Res<Option<MbTracklist>> {
        let mbid = target.mbid.to_ascii_lowercase();
        if !is_catalogue_mbid(&mbid) {
            return Ok(None);
        }
        let release = target.kind == TargetKind::Release;
        static COMPACT_RECORDED: OnceLock<String> = OnceLock::new();
        static RECORDED: OnceLock<String> = OnceLock::new();
        let titles = crate::catalogue::track_titles(&self.client).await;
        let rows = self
            .rows(
                "tracklist",
                [
                    titles.shown(&RECORDED, TRACKLIST_SQL),
                    titles.shown(&COMPACT_RECORDED, compact::TRACKLIST),
                ],
                &[
                    (&release, Type::BOOL),
                    (&mbid, Type::TEXT),
                    (&with_codes, Type::BOOL),
                ],
            )
            .await?;
        let (Some(first), true) = (rows.first(), rows.len() <= 200) else {
            return Ok(None);
        };
        let artist: Option<String> = get(first, "album_artist")?;
        let release_mbid: String = get(first, "release")?;
        let listed = |row: &Row| -> Res<MbListedTrack> {
            let length: Option<i32> = get(row, "duration_ms")?;
            let (medium_no, track_no) = position(row)?;
            Ok(MbListedTrack {
                medium_no,
                track_no,
                recording_mbid: get(row, "recording")?,
                title: get(row, "title")?,
                printed: get(row, "printed")?,
                length_ms: length.and_then(|ms| u32::try_from(ms).ok()),
            })
        };
        let params: [Param; 1] = [(&release_mbid, Type::TEXT)];
        let others = self
            .rows(
                "tracklist_elsewhere",
                [ELSEWHERE_SQL, compact::ELSEWHERE],
                &params,
            )
            .await?;
        let elsewhere = (others.len() <= 200).then(|| others.iter().map(listed).collect());
        Ok(Some(MbTracklist {
            artist: artist.unwrap_or_default(),
            tracks: rows.iter().map(listed).collect::<Res<_>>()?,
            elsewhere: elsewhere.transpose()?,
            release_mbid,
        }))
    }

    async fn by_artist_title(&self, track: &SourceTrack) -> Res<Found> {
        let Some(pattern) = artist_pattern(&track.artist) else {
            return Ok((Vec::new(), false));
        };
        let isrc = track.isrc.as_ref().map(|i| i.as_str());
        let params: [Param; 4] = [
            (&pattern, Type::TEXT),
            (&track.title, Type::TEXT),
            (&MAX_RECORDINGS, Type::INT8),
            (&isrc, Type::TEXT),
        ];
        let rows = self
            .rows(
                "artist_title",
                [&artist_title_sql(), compact::ARTIST_TITLE],
                &params,
            )
            .await?;
        let over = rows.first().map(|r| get(r, "over")).transpose()?;
        let hits = rows.iter().filter(|r| {
            r.try_get::<_, Option<String>>("mbid")
                .ok()
                .flatten()
                .is_some()
        });
        Ok((
            hits.map(recording).collect::<Res<_>>()?,
            over.unwrap_or(true),
        ))
    }
}

fn get<'a, T: tokio_postgres::types::FromSql<'a>>(row: &'a Row, column: &str) -> Res<T> {
    row.try_get(column).map_err(|_| StoreError)
}

fn position(row: &Row) -> Res<(u32, u32)> {
    let (disc, track): (i64, i64) = (get(row, "disc")?, get(row, "track")?);
    Ok((
        u32::try_from(disc).map_err(|_| StoreError)?,
        u32::try_from(track).map_err(|_| StoreError)?,
    ))
}

fn recording(row: &Row) -> Res<MbRecording> {
    let length: Option<i32> = get(row, "duration_ms")?;
    let artist: Option<String> = get(row, "artist_name")?;
    Ok(MbRecording {
        recording_mbid: get(row, "mbid")?,
        artist_name: artist.unwrap_or_default(),
        title: get(row, "title")?,
        length_ms: length.and_then(|ms| u32::try_from(ms).ok()),
        isrcs: get(row, "isrcs")?,
    })
}

pub(super) fn judge(track: &SourceTrack, evidence: &MbEvidence, cut: [bool; 2]) -> MatchOutcome {
    let outcome = match_track(track, evidence);
    let reason = match (&outcome, cut) {
        (_, [true, _]) => ReviewReason::IsrcAmbiguous,
        (MatchOutcome::RecordingMatch { basis, .. }, [_, true])
            if *basis == MatchBasis::ArtistTitleLength =>
        {
            ReviewReason::ArtistTitleAmbiguous
        }
        _ => return outcome,
    };
    MatchOutcome::NeedsReview {
        reasons: vec![reason],
    }
}

impl<C: PgQuery> Mirror for PgMirror<C> {
    async fn target_hints(&self, target: &Target) -> Result<Option<TargetHints>, StoreError> {
        let mbid = target.mbid.to_ascii_lowercase();
        if !is_catalogue_mbid(&mbid) {
            return Ok(None);
        }
        let recording_hints = recording_hints_sql();
        let sql = match target.kind {
            TargetKind::Recording => [recording_hints.as_str(), compact::RECORDING_HINTS],
            TargetKind::Release => [RELEASE_HINTS_SQL, compact::RELEASE_HINTS],
        };
        let rows = self.rows("hints", sql, &[(&mbid, Type::TEXT)]).await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        Ok(Some(TargetHints {
            isrcs: get(row, "isrcs")?,
            barcodes: get(row, "barcodes")?,
            artist: get(row, "artist_name")?,
            title: get(row, "title")?,
        }))
    }

    async fn match_track(&self, track: &SourceTrack) -> Result<MatchOutcome, StoreError> {
        let (by_isrc, isrc_cut) = match &track.isrc {
            Some(isrc) => self.by_isrc(isrc.as_str()).await?,
            None => (Vec::new(), false),
        };
        let mut evidence = MbEvidence {
            recordings_for_isrc: by_isrc,
            ..MbEvidence::default()
        };
        let early = judge(track, &evidence, [isrc_cut, false]);
        if matches!(early, MatchOutcome::RecordingMatch { basis, .. } if basis == MatchBasis::Isrc)
        {
            return Ok(early);
        }
        let (by_text, text_cut) = self.by_artist_title(track).await?;
        evidence.recordings_for_artist_title = by_text;
        Ok(judge(track, &evidence, [isrc_cut, text_cut]))
    }

    async fn target_carries(&self, target: &Target, track: &SourceTrack) -> Res<bool> {
        let mbid = target.mbid.to_ascii_lowercase();
        let (true, Some(isrc), Some(duration)) = (
            target.kind == TargetKind::Recording && is_catalogue_mbid(&mbid),
            track.isrc.as_ref(),
            track.duration_ms,
        ) else {
            return Ok(false);
        };
        let tolerance = i64::from(nntune_music_source::matching::ISRC_LENGTH_TOLERANCE_MS);
        let rows = self
            .rows(
                "carries",
                [TARGET_CARRIES_SQL, compact::TARGET_CARRIES],
                &[
                    (&mbid, Type::TEXT),
                    (&isrc.as_str(), Type::TEXT),
                    (&i64::from(duration), Type::INT8),
                    (&tolerance, Type::INT8),
                ],
            )
            .await?;
        Ok(!rows.is_empty())
    }

    async fn album_at(&self, target: &Target, track: &SourceTrack) -> Res<Option<MatchOutcome>> {
        let (Some(album), Some(isrc), Some(disc), Some(slot)) = (
            track.album.as_deref(),
            track.isrc.as_ref(),
            track.disc_number,
            track.track_number,
        ) else {
            return Ok(None);
        };
        let duration = track.duration_ms.map(i64::from);
        let tolerance = i64::from(nntune_music_source::matching::ISRC_LENGTH_TOLERANCE_MS);
        let rows = self
            .rows(
                "album_at",
                [&album_at_sql(), compact::ALBUM_AT],
                &[
                    (&(target.kind == TargetKind::Release), Type::BOOL),
                    (&target.mbid, Type::TEXT),
                    (&i64::from(disc), Type::INT8),
                    (&i64::from(slot), Type::INT8),
                    (&isrc.as_str(), Type::TEXT),
                    (&album, Type::TEXT),
                    (&duration, Type::INT8),
                    (&tolerance, Type::INT8),
                    (&without_edition(album), Type::TEXT),
                ],
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Ok(None);
        };
        Ok(Some(MatchOutcome::Match {
            release_mbid: get(row, "release")?,
            recording_mbid: get(row, "recording")?,
            medium_no: disc,
            track_no: slot,
        }))
    }

    async fn barcode_at(&self, target: &Target, track: &SourceTrack) -> Res<Option<MatchOutcome>> {
        let (Some(upc), Some(disc), Some(slot), Some(duration)) = (
            track.upc.as_ref(),
            track.disc_number,
            track.track_number,
            track.duration_ms,
        ) else {
            return Ok(None);
        };
        let (barcode, duration) = (upc.gtin14(), i64::from(duration));
        let tolerance = i64::from(nntune_music_source::matching::ARTIST_TITLE_LENGTH_TOLERANCE_MS);
        let isrc = track.isrc.as_ref().map(|i| i.as_str());
        let rows = self
            .rows(
                "barcode_at",
                [&barcode_at_sql(), compact::BARCODE_AT],
                &[
                    (&(target.kind == TargetKind::Release), Type::BOOL),
                    (&target.mbid, Type::TEXT),
                    (&i64::from(disc), Type::INT8),
                    (&i64::from(slot), Type::INT8),
                    (&barcode, Type::TEXT),
                    (&duration, Type::INT8),
                    (&tolerance, Type::INT8),
                    (&isrc, Type::TEXT),
                ],
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Ok(None);
        };
        let release: String = get(row, "release")?;
        if target.kind == TargetKind::Release && release != target.mbid {
            return Ok(None);
        }
        Ok(Some(MatchOutcome::Match {
            release_mbid: release,
            recording_mbid: get(row, "recording")?,
            medium_no: disc,
            track_no: slot,
        }))
    }

    async fn other_edition(&self, target: &Target, track: &SourceTrack) -> Res<bool> {
        let (TargetKind::Release, Some(upc)) = (target.kind, track.upc.as_ref()) else {
            return Ok(false);
        };
        let rows = self
            .rows(
                "other_edition",
                [&group_barcode_sql(), compact::GROUP_BARCODE],
                &[(&upc.gtin14(), Type::TEXT), (&target.mbid, Type::TEXT)],
            )
            .await?;
        let [row] = rows.as_slice() else {
            return Ok(false);
        };
        get(row, "known")
    }

    async fn tracklist_without_isrcs(&self, target: &Target) -> Res<Option<MbTracklist>> {
        self.listing(target, false).await
    }

    async fn tracklist(&self, target: &Target) -> Res<Option<MbTracklist>> {
        self.listing(target, true).await
    }

    async fn album_files_match(&self, release: &str, files: &[JobFile]) -> Res<Option<AlbumMatch>> {
        // Two files at one disc and track leave which of them is the track unresolved.
        let mut at: Vec<_> = (files.iter())
            .filter_map(|f| f.disc_number.zip(f.track_number))
            .collect();
        at.sort_unstable();
        if at.windows(2).any(|pair| pair[0] == pair[1]) {
            return Ok(None);
        }
        let manifest = serde_json::Value::Array(files.iter().map(|f| serde_json::json!({
            "disc": f.disc_number, "track": f.track_number, "isrc": f.isrc.as_ref().map(|i| i.as_str()),
        })).collect()).to_string();
        let count = files.len() as i64;
        let rows = self
            .rows(
                "album_files",
                [ALBUM_FILES_SQL, compact::ALBUM_FILES],
                &[
                    (&release, Type::TEXT),
                    (&manifest, Type::TEXT),
                    (&count, Type::INT8),
                ],
            )
            .await?;
        let Some(row) = rows.first() else {
            return self.album_files_by_position(release, files).await;
        };
        let (discs, tracks): (Vec<i64>, Vec<i64>) = (get(row, "discs")?, get(row, "tracks")?);
        let position = |(d, t): (i64, i64)| Some((u32::try_from(d).ok()?, u32::try_from(t).ok()?));
        let positions = discs.into_iter().zip(tracks).map(position);
        Ok(Some(AlbumMatch {
            release_mbid: get(row, "release")?,
            positions: positions.collect::<Option<_>>().ok_or(StoreError)?,
            same_edition: get(row, "same_edition")?,
        }))
    }

    async fn misnamed(&self, codes: &[Code]) -> Res<Vec<Code>> {
        let mut asked: Vec<_> = (codes.iter())
            .filter(|c| matches!(c.claim, Claim::Isrc | Claim::Barcode) && is_catalogue_mbid(&c.of))
            .cloned()
            .collect();
        asked.sort_unstable();
        asked.dedup();
        if asked.is_empty() {
            return Ok(Vec::new());
        }
        let claim = |c: &Code| {
            if c.claim == Claim::Isrc {
                "isrc"
            } else {
                "barcode"
            }
        };
        let claims: Vec<_> = asked.iter().map(claim).collect();
        let found: Vec<_> = asked.iter().map(|c| c.code.as_str()).collect();
        let of: Vec<_> = asked.iter().map(|c| c.of.as_str()).collect();
        let params: [Param; 3] = [
            (&claims, Type::TEXT_ARRAY),
            (&found, Type::TEXT_ARRAY),
            (&of, Type::TEXT_ARRAY),
        ];
        let rows = self
            .rows("misnamed", [MISNAMED_SQL, compact::MISNAMED], &params)
            .await?;
        let at = |row: &Row| -> Res<Code> {
            let n: i64 = get(row, "n")?;
            let n = usize::try_from(n - 1).map_err(|_| StoreError)?;
            asked.get(n).cloned().ok_or(StoreError)
        };
        rows.iter().map(at).collect()
    }
}

#[cfg(any(
    all(target_arch = "wasm32", feature = "encrypted-upload-caller"),
    all(test, feature = "postgres-tests")
))]
const OCCURRENCE_SQL: &str =
    "SELECT t.release_mbid::text, rec.mbid::text, t.medium_no::int4, t.track_no::int4,
                    rec.title, a.name AS album_artist, rel.title
             FROM public.mb_track t
             JOIN public.mb_recording rec ON rec.mbid = t.recording_mbid
             JOIN public.mb_release rel ON rel.mbid = t.release_mbid
             JOIN public.mb_artist a ON a.mbid = rel.artist_mbid
             WHERE t.release_mbid = COALESCE($2::text::uuid, rec.release_mbid)
               AND t.medium_no > 0 AND t.track_no > 0
               AND (rec.mbid = $1::text::uuid OR ($1 IS NULL AND $2 IS NOT NULL AND ($5::text IS NOT NULL
                    OR NOT EXISTS (SELECT FROM public.mb_recording_isrc n WHERE n.recording_mbid = rec.mbid))))
               AND ($2 IS NULL OR (t.medium_no = $3 AND t.track_no = $4))
               AND ($5::text IS NULL OR EXISTS (SELECT FROM public.mb_recording_isrc i
                    WHERE i.recording_mbid = rec.mbid AND i.isrc = $5)
                    OR ($2 IS NOT NULL AND NOT EXISTS (SELECT FROM public.mb_recording_isrc n
                         WHERE n.recording_mbid = rec.mbid)
                       AND NOT EXISTS (SELECT FROM public.mb_recording_isrc k WHERE k.isrc = $5)))
             LIMIT 2";

#[cfg(any(
    all(target_arch = "wasm32", feature = "encrypted-upload-caller"),
    all(test, feature = "postgres-tests")
))]
impl<C: PgQuery> PgMirror<C> {
    pub(super) async fn occurrence(
        &self,
        file: super::SinkFile<'_>,
    ) -> Result<Row, super::HandoffError> {
        use super::pull::{refuse, retry};

        let recording = &file.file.recording_mbid;
        let release = file.release_mbid;
        let disc = file.file.disc_number.and_then(|n| i32::try_from(n).ok());
        let track = file.file.track_number.and_then(|n| i32::try_from(n).ok());
        let isrc = &file.file.isrc;
        let rows = self
            .client
            .query_mirror(
                OCCURRENCE_SQL,
                compact::OCCURRENCE,
                &[
                    (recording, Type::TEXT),
                    (&release, Type::TEXT),
                    (&disc, Type::INT4),
                    (&track, Type::INT4),
                    (isrc, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| retry("fulfilment_mirror_unavailable"))?;
        let mut rows = rows.into_iter();
        match (rows.next(), rows.next()) {
            (Some(row), None) => Ok(row),
            _ => Err(refuse("fulfilment_occurrence_unconfirmed")),
        }
    }
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
impl<C: PgQuery> PgMirror<C> {
    pub(crate) async fn fulfilment_tags(
        &self,
        file: super::SinkFile<'_>,
    ) -> Result<super::runtime_ingest::Tags, super::HandoffError> {
        let row = self.occurrence(file).await?;
        Ok(super::runtime_ingest::Tags {
            release: row.get(0),
            recording: row.get(1),
            disc: row.get(2),
            track: row.get(3),
            title: row.get(4),
            artist: row.get(5),
            album: row.get(6),
        })
    }
}
