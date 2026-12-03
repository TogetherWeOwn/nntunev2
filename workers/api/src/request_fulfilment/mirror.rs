//! The MusicBrainz lookup for fulfilment over the mirror cluster: what to
//! ask the source for, and the evidence the pure matcher confirms a source
//! track against. The mirror carries no barcodes, so a release is never
//! confirmed by barcode and release targets wait for super-admin review.

use nntune_music_source::matching::fold;
use nntune_music_source::{match_track, MatchOutcome, MbEvidence, MbRecording, SourceTrack};
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::Row;

use super::{Mirror, StoreError, Target, TargetHints, TargetKind};
use crate::catalogue::is_catalogue_mbid;
use crate::postgres::PgQuery;

/// Rows per evidence list; the matcher reviews anything ambiguous anyway.
pub(super) const MAX_RECORDINGS: i64 = 50;

/// The recording's ISRCs, bounded.
const ISRCS: &str = "ARRAY(SELECT o.isrc FROM mb_recording_isrc o \
     WHERE o.recording_mbid = rec.mbid ORDER BY o.isrc LIMIT 20) AS isrcs";

pub(super) fn recording_hints_sql() -> String {
    format!(
        "SELECT rec.title, a.name AS artist_name, {ISRCS} FROM mb_recording rec \
         LEFT JOIN mb_release r ON r.mbid = rec.release_mbid \
         LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid WHERE rec.mbid = $1::text::uuid"
    )
}

pub(super) const RELEASE_HINTS_SQL: &str =
    "SELECT r.title, a.name AS artist_name, ARRAY[]::text[] AS isrcs FROM mb_release r \
     LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid WHERE r.mbid = $1::text::uuid";

const RECORDING_COLUMNS: &str = "rec.mbid::text AS mbid, rec.title, rec.duration_ms";

pub(super) fn isrc_sql() -> String {
    format!(
        "SELECT {RECORDING_COLUMNS}, a.name AS artist_name, {ISRCS} \
         FROM mb_recording_isrc i JOIN mb_recording rec ON rec.mbid = i.recording_mbid \
         LEFT JOIN mb_release r ON r.mbid = rec.release_mbid \
         LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
         WHERE i.isrc = $1 ORDER BY rec.mbid LIMIT $2"
    )
}

/// Artists by escaped `ILIKE` pattern (trigram-indexed), their releases,
/// then tracks whose title folds like [`fold`] does.
pub(super) fn artist_title_sql() -> String {
    format!(
        "WITH artists AS (SELECT mbid, name FROM mb_artist WHERE name ILIKE $1 \
           ORDER BY mbid LIMIT 20), \
         releases AS (SELECT r.mbid, a.name FROM artists a \
           JOIN mb_release r ON r.artist_mbid = a.mbid ORDER BY r.mbid LIMIT 1000) \
         SELECT DISTINCT ON (rec.mbid) {RECORDING_COLUMNS}, rel.name AS artist_name, {ISRCS} \
         FROM releases rel JOIN mb_track t ON t.release_mbid = rel.mbid \
         JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
         WHERE regexp_replace(btrim(translate(lower(rec.title), $3, $4)), '\\s+', ' ', 'g') = $2 \
         ORDER BY rec.mbid, rel.name LIMIT $5"
    )
}

/// The characters [`fold`] maps to ASCII, and their targets.
pub(super) const FOLD_FROM: &str = "\u{2018}\u{2019}\u{02bc}\u{201c}\u{201d}\
     \u{2010}\u{2011}\u{2012}\u{2013}\u{2014}\u{2015}";
pub(super) const FOLD_TO: &str = "'''\"\"------";

/// An `ILIKE` pattern for `artist`: wildcards escaped, any quote or dash
/// (straight or typographic) a one-character wildcard, whitespace runs `%`.
pub(super) fn artist_pattern(artist: &str) -> String {
    let mut out = String::new();
    for word in artist.split_whitespace() {
        if !out.is_empty() {
            out.push('%');
        }
        for c in word.chars() {
            match c {
                '%' | '_' | '\\' => out.extend(['\\', c]),
                '\'' | '"' | '-' => out.push('_'),
                c if FOLD_FROM.contains(c) => out.push('_'),
                c => out.push(c),
            }
        }
    }
    out
}

pub struct PgMirror<C> {
    client: C,
}

impl<C: PgQuery> PgMirror<C> {
    /// `client` is a connection to the mirror cluster (`MB_DB`).
    pub fn new(client: C) -> Self {
        Self { client }
    }

    async fn rows(&self, sql: &str, params: &[(&(dyn ToSql + Sync), Type)]) -> Res<Vec<Row>> {
        self.client
            .query_typed(sql, params)
            .await
            .map_err(|_| StoreError)
    }

    async fn by_isrc(&self, isrc: &str) -> Res<Vec<MbRecording>> {
        let params: [(&(dyn ToSql + Sync), Type); 2] =
            [(&isrc, Type::TEXT), (&MAX_RECORDINGS, Type::INT8)];
        let rows = self.rows(&isrc_sql(), &params).await?;
        rows.iter().map(recording).collect()
    }

    async fn by_artist_title(&self, artist: &str, title: &str) -> Res<Vec<MbRecording>> {
        let (pattern, title) = (artist_pattern(artist), fold(title));
        if pattern.is_empty() || title.is_empty() {
            return Ok(Vec::new());
        }
        let params: [(&(dyn ToSql + Sync), Type); 5] = [
            (&pattern, Type::TEXT),
            (&title, Type::TEXT),
            (&FOLD_FROM, Type::TEXT),
            (&FOLD_TO, Type::TEXT),
            (&MAX_RECORDINGS, Type::INT8),
        ];
        let rows = self.rows(&artist_title_sql(), &params).await?;
        rows.iter().map(recording).collect()
    }
}

type Res<T> = Result<T, StoreError>;

fn get<'a, T: tokio_postgres::types::FromSql<'a>>(row: &'a Row, column: &str) -> Res<T> {
    row.try_get(column).map_err(|_| StoreError)
}

/// A recording row; a missing artist becomes empty text, which never folds
/// equal to a source artist.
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

impl<C: PgQuery> Mirror for PgMirror<C> {
    async fn target_hints(&self, target: &Target) -> Result<Option<TargetHints>, StoreError> {
        let mbid = target.mbid.to_ascii_lowercase();
        if !is_catalogue_mbid(&mbid) {
            return Ok(None);
        }
        let sql = match target.kind {
            TargetKind::Recording => recording_hints_sql(),
            TargetKind::Release => RELEASE_HINTS_SQL.to_owned(),
        };
        let rows = self.rows(&sql, &[(&mbid, Type::TEXT)]).await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        Ok(Some(TargetHints {
            isrcs: get(row, "isrcs")?,
            barcodes: Vec::new(),
            artist: get(row, "artist_name")?,
            title: get(row, "title")?,
        }))
    }

    async fn match_track(&self, track: &SourceTrack) -> Result<MatchOutcome, StoreError> {
        let recordings_for_isrc = match &track.isrc {
            Some(isrc) => self.by_isrc(isrc.as_str()).await?,
            None => Vec::new(),
        };
        let evidence = MbEvidence {
            releases_for_barcode: Vec::new(),
            recordings_for_isrc,
            recordings_for_artist_title: self.by_artist_title(&track.artist, &track.title).await?,
        };
        Ok(match_track(track, &evidence))
    }
}
