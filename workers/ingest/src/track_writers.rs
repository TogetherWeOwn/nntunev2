use nntune_core::{
    nzb::File,
    original_source::{OriginalSource, RangeHint, SourceError},
};

use crate::jobs::validate_job_id;
use crate::matching::MbRecording;
use crate::queue::validate_mbid;

pub const ENVELOPE_NONCE_BYTES: usize = 12;

pub const ENVELOPE_WRAPPED_DEK_BYTES: usize = 48;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRow<'a> {
    pub release_id: &'a str,
    pub title: &'a str,
    /// Positions bind as Postgres `INTEGER`, not the match parser's `i16`.
    pub medium_no: i32,
    pub track_no: i32,
    pub mbid: &'a str,
    pub file_ordinal: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSkipKind {
    Recording,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackSkip {
    pub index: usize,
    pub kind: TrackSkipKind,
    pub reason: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackDerivation<'a> {
    pub matched: bool,
    pub rows: Vec<TrackRow<'a>>,
    pub skips: Vec<TrackSkip>,
}

pub fn derive_track_rows<'a>(
    release_mbid: Option<&'a str>,
    files: &'a [File],
    recordings: &'a [MbRecording],
) -> Result<TrackDerivation<'a>, &'static str> {
    let Some(release_mbid) = release_mbid else {
        return Ok(TrackDerivation {
            matched: false,
            rows: Vec::new(),
            skips: Vec::new(),
        });
    };
    if !validate_mbid(release_mbid) {
        return Err("release mbid must be canonical 8-4-4-4-12 hex");
    }
    if files.len() > nntune_core::nzb::MAX_FILES
        || recordings.len() > crate::matching::MAX_RECORDING_MBIDS
    {
        return Err("track derivation input exceeds file or recording limit");
    }
    let mut ordinals = std::collections::HashSet::with_capacity(files.len());
    if files
        .iter()
        .any(|f| f.ordinal >= nntune_core::nzb::MAX_FILES || !ordinals.insert(f.ordinal))
    {
        return Err("file ordinals must be unique and within the NZB file limit");
    }
    let mut audio: Vec<&File> = files
        .iter()
        .filter(|file| file.role.as_str() == "content")
        .collect();
    audio.sort_by_key(|file| file.ordinal);
    let mut rows = Vec::new();
    let mut skips = Vec::new();
    let mut seen_positions = std::collections::HashSet::new();
    let paired = audio.len().min(recordings.len());
    for (index, (file, recording)) in audio.iter().zip(recordings.iter()).enumerate() {
        match track_row_for(release_mbid, recording, file.ordinal) {
            Ok(row) if seen_positions.insert((row.medium_no, row.track_no)) => rows.push(row),
            Ok(_) => skips.push(TrackSkip {
                index,
                kind: TrackSkipKind::Recording,
                reason: "duplicate recording medium/track position",
            }),
            Err(reason) => skips.push(TrackSkip {
                index,
                kind: TrackSkipKind::Recording,
                reason,
            }),
        }
    }
    for index in paired..recordings.len() {
        skips.push(TrackSkip {
            index,
            kind: TrackSkipKind::Recording,
            reason: "no content file backs this recording",
        });
    }
    for file in audio.iter().skip(paired) {
        skips.push(TrackSkip {
            index: file.ordinal,
            kind: TrackSkipKind::File,
            reason: "no recording backs this content file",
        });
    }
    Ok(TrackDerivation {
        matched: true,
        rows,
        skips,
    })
}

pub(crate) fn track_row_for<'a>(
    release_mbid: &'a str,
    recording: &'a MbRecording,
    file_ordinal: usize,
) -> Result<TrackRow<'a>, &'static str> {
    let (Some(medium_no), Some(track_no)) = (recording.medium_no, recording.track_no) else {
        return Err("recording medium/track position missing");
    };
    let row = TrackRow {
        release_id: release_mbid,
        title: recording.title.trim(),
        medium_no: i32::from(medium_no),
        track_no: i32::from(track_no),
        mbid: recording.mbid.as_str(),
        file_ordinal,
    };
    validate_track_row(&row)?;
    Ok(row)
}

pub fn validate_track_row(row: &TrackRow) -> Result<(), &'static str> {
    if !validate_mbid(row.release_id) {
        return Err("release mbid must be canonical 8-4-4-4-12 hex");
    }
    if !validate_mbid(row.mbid) {
        return Err("recording mbid must be canonical 8-4-4-4-12 hex");
    }
    if row.medium_no < 1 || row.track_no < 1 {
        return Err("recording medium/track position must be >= 1");
    }
    if row.title.trim().is_empty() {
        return Err("recording title missing from match");
    }
    if row.title.contains('\0') {
        return Err("recording title must not contain NUL");
    }
    Ok(())
}

pub const TRACK_INSERT_PARAM_ORDER: [&str; 6] = [
    "mbid",
    "release_id",
    "title",
    "medium_no",
    "track_no",
    "source_job_id",
];

pub fn upsert_track_sql() -> &'static str {
    "INSERT INTO tracks (mbid, release_id, title, medium_no, track_no) SELECT $1::text::uuid, $2::text::uuid, $3, $4, $5 FROM (SELECT id FROM ingest_jobs WHERE id = $6 FOR SHARE) AS writer_fence ON CONFLICT (release_id, medium_no, track_no) DO NOTHING"
}

pub fn select_track_id_by_position_sql() -> &'static str {
    "SELECT id FROM tracks WHERE release_id = $1::text::uuid AND medium_no = $2 AND track_no = $3"
}

pub struct SourceTrack<'a> {
    pub id: &'a str,
    pub release_id: &'a str,
    pub medium_no: i32,
    pub track_no: i32,
    pub recording_id: &'a str,
}

pub fn select_track_for_source_sql() -> &'static str {
    "SELECT id::text, release_id::text, medium_no, track_no, mbid::text FROM tracks WHERE release_id = $1::text::uuid AND medium_no = $2 AND track_no = $3"
}

#[allow(
    clippy::too_many_arguments,
    reason = "public source row builder takes explicit persisted column inputs"
)]
pub fn original_source_for_track(
    persisted_job_id: &str,
    release_id: &str,
    files: &[File],
    recordings: &[MbRecording],
    selected: &SourceTrack<'_>,
    decoded_file_size: u64,
    range_hint: Option<RangeHint>,
) -> Result<OriginalSource, SourceError> {
    if !validate_job_id(persisted_job_id) {
        return Err(SourceError::Binding);
    }
    let derived =
        derive_track_rows(Some(release_id), files, recordings).map_err(|_| SourceError::Binding)?;
    let row = derived
        .rows
        .iter()
        .find(|r| r.medium_no == selected.medium_no && r.track_no == selected.track_no)
        .ok_or(SourceError::Binding)?;
    // Postgres UUID::text canonicalizes hex case; compare the validated
    // identities, not the match response's original spelling.
    if !row.release_id.eq_ignore_ascii_case(selected.release_id)
        || !row.mbid.eq_ignore_ascii_case(selected.recording_id)
    {
        return Err(SourceError::Binding);
    }
    let file = files
        .iter()
        .find(|f| f.ordinal == row.file_ordinal)
        .ok_or(SourceError::Binding)?;
    OriginalSource::from_file(
        selected.id,
        persisted_job_id,
        file,
        decoded_file_size,
        range_hint,
    )
}

#[derive(Clone, PartialEq, Eq)]
pub struct TrackSourceParams<'a> {
    pub track_id: &'a str,
    pub source_job_id: &'a str,
    pub indexer_id: Option<&'a str>,
    pub nzb_ref_encrypted: &'a [u8],
    pub nzb_ref_kek_version: i32,
    pub nzb_ref_dek_wrapped_nonce: &'a [u8],
    pub nzb_ref_dek_wrapped: &'a [u8],
    pub nzb_ref_payload_nonce: &'a [u8],
    pub nzb_ref_payload_format: i16,
}

impl std::fmt::Debug for TrackSourceParams<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrackSourceParams")
            .field("track_id", &self.track_id)
            .field("source_job_id", &self.source_job_id)
            .field("indexer_id", &self.indexer_id)
            .field("nzb_ref_encrypted_len", &self.nzb_ref_encrypted.len())
            .field("nzb_ref_kek_version", &self.nzb_ref_kek_version)
            .field(
                "nzb_ref_dek_wrapped_nonce_len",
                &self.nzb_ref_dek_wrapped_nonce.len(),
            )
            .field("nzb_ref_dek_wrapped_len", &self.nzb_ref_dek_wrapped.len())
            .field(
                "nzb_ref_payload_nonce_len",
                &self.nzb_ref_payload_nonce.len(),
            )
            .field("nzb_ref_payload_format", &self.nzb_ref_payload_format)
            .finish()
    }
}

pub fn validate_track_source_params(params: &TrackSourceParams) -> Result<(), &'static str> {
    if !validate_mbid(params.track_id) {
        return Err("track id must be canonical 8-4-4-4-12 hex");
    }
    if !validate_job_id(params.source_job_id) {
        return Err("job id must be 1..=64 url-safe chars");
    }
    if let Some(indexer_id) = params.indexer_id {
        if !validate_mbid(indexer_id) {
            return Err("indexer id must be canonical 8-4-4-4-12 hex");
        }
    }
    if params.nzb_ref_encrypted.is_empty() {
        return Err("nzb_ref payload must be non-empty");
    }
    if params.nzb_ref_kek_version < 0 {
        return Err("nzb_ref kek version must be >= 0");
    }
    if params.nzb_ref_dek_wrapped_nonce.len() != ENVELOPE_NONCE_BYTES {
        return Err("nzb_ref dek wrap nonce must be 12 bytes");
    }
    if params.nzb_ref_dek_wrapped.len() != ENVELOPE_WRAPPED_DEK_BYTES {
        return Err("nzb_ref wrapped dek must be 48 bytes");
    }
    if params.nzb_ref_payload_nonce.len() != ENVELOPE_NONCE_BYTES {
        return Err("nzb_ref payload nonce must be 12 bytes");
    }
    Ok(())
}

pub const TRACK_SOURCE_PARAM_ORDER: [&str; 9] = [
    "track_id",
    "source_job_id",
    "indexer_id",
    "nzb_ref_encrypted",
    "nzb_ref_kek_version",
    "nzb_ref_dek_wrapped_nonce",
    "nzb_ref_dek_wrapped",
    "nzb_ref_payload_nonce",
    "nzb_ref_payload_format",
];

pub fn upsert_track_source_sql() -> &'static str {
    "INSERT INTO track_sources (track_id, source_job_id, indexer_id, nzb_ref_encrypted, nzb_ref_envelope_version, nzb_ref_kek_version, nzb_ref_dek_wrapped_nonce, nzb_ref_dek_wrapped, nzb_ref_payload_nonce, nzb_ref_payload_format) SELECT $1::text::uuid, $2, $3::text::uuid, $4, 2, $5, $6, $7, $8, $9 FROM (SELECT id FROM ingest_jobs WHERE id = $2 FOR SHARE) AS writer_fence ON CONFLICT (track_id) DO NOTHING"
}

pub fn select_track_source_by_pk_sql() -> &'static str {
    "SELECT track_id FROM track_sources WHERE track_id = $1::text::uuid"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackWriteOutcome {
    Written,
    Duplicate,
    FenceRefused,
}

pub const fn classify_track_zero_rows(row_exists: bool) -> TrackWriteOutcome {
    if row_exists {
        TrackWriteOutcome::Duplicate
    } else {
        TrackWriteOutcome::FenceRefused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE: &str = "aaaaaaaa-1111-4111-8111-111111111111";
    const REC1: &str = "11111111-1111-4111-8111-111111111111";
    const REC2: &str = "22222222-2222-4222-8222-222222222222";

    fn recording(mbid: &str, title: &str, medium: Option<i16>, track: Option<i16>) -> MbRecording {
        MbRecording {
            mbid: mbid.to_string(),
            title: title.to_string(),
            track_no: track,
            medium_no: medium,
        }
    }

    fn file(ordinal: usize, role: &str) -> File {
        File {
            ordinal,
            subject: format!("subject {ordinal}"),
            filename: Some(format!("{ordinal:02} track.flac")),
            role: role.to_string(),
            container: "flac".to_string(),
            posted_at_unix: 1700000000,
            segments: Vec::new(),
        }
    }

    #[test]
    fn tracks_insert_shape_is_pinned() {
        assert_eq!(
            upsert_track_sql(),
            "INSERT INTO tracks (mbid, release_id, title, medium_no, track_no) \
             SELECT $1::text::uuid, $2::text::uuid, $3, $4, $5 \
             FROM (SELECT id FROM ingest_jobs WHERE id = $6 FOR SHARE) AS writer_fence \
             ON CONFLICT (release_id, medium_no, track_no) DO NOTHING"
        );
        assert_eq!(
            TRACK_INSERT_PARAM_ORDER,
            [
                "mbid",
                "release_id",
                "title",
                "medium_no",
                "track_no",
                "source_job_id"
            ]
        );
        let sql = upsert_track_sql();
        assert!(
            sql.contains(
                "SELECT $1::text::uuid, $2::text::uuid, $3, $4, $5 FROM (SELECT id FROM ingest_jobs WHERE id = $6 FOR SHARE) AS writer_fence"
            ),
            "{sql}"
        );
        assert!(!sql.contains("FOR UPDATE"), "{sql}");
        assert!(!sql.contains("NOWAIT"), "{sql}");
        assert!(!sql.contains("SKIP LOCKED"), "{sql}");
        assert!(
            sql.contains("INSERT INTO tracks (mbid, release_id, title, medium_no, track_no)"),
            "{sql}"
        );
        assert!(!sql.contains("duration_ms"), "{sql}");
        assert!(
            sql.contains("ON CONFLICT (release_id, medium_no, track_no) DO NOTHING"),
            "{sql}"
        );
        assert!(!sql.contains("ON CONFLICT (id)"), "{sql}");
    }

    #[test]
    fn track_source_insert_shape_is_pinned() {
        assert_eq!(
            upsert_track_source_sql(),
            "INSERT INTO track_sources (track_id, source_job_id, indexer_id, nzb_ref_encrypted, nzb_ref_envelope_version, nzb_ref_kek_version, nzb_ref_dek_wrapped_nonce, nzb_ref_dek_wrapped, nzb_ref_payload_nonce, nzb_ref_payload_format) \
             SELECT $1::text::uuid, $2, $3::text::uuid, $4, 2, $5, $6, $7, $8, $9 \
             FROM (SELECT id FROM ingest_jobs WHERE id = $2 FOR SHARE) AS writer_fence \
             ON CONFLICT (track_id) DO NOTHING"
        );
        assert_eq!(
            TRACK_SOURCE_PARAM_ORDER,
            [
                "track_id",
                "source_job_id",
                "indexer_id",
                "nzb_ref_encrypted",
                "nzb_ref_kek_version",
                "nzb_ref_dek_wrapped_nonce",
                "nzb_ref_dek_wrapped",
                "nzb_ref_payload_nonce",
                "nzb_ref_payload_format",
            ]
        );
        let sql = upsert_track_source_sql();
        assert!(
            sql.contains(
                "SELECT $1::text::uuid, $2, $3::text::uuid, $4, 2, $5, $6, $7, $8, $9 FROM (SELECT id FROM ingest_jobs WHERE id = $2 FOR SHARE) AS writer_fence"
            ),
            "{sql}"
        );
        assert!(!sql.contains("FOR UPDATE"), "{sql}");
        assert!(!sql.contains("NOWAIT"), "{sql}");
        assert!(!sql.contains("SKIP LOCKED"), "{sql}");
        assert!(sql.contains("nzb_ref_envelope_version"), "{sql}");
        assert!(sql.contains(", $4, 2, $5,"), "{sql}");
        assert!(sql.contains("ON CONFLICT (track_id) DO NOTHING"), "{sql}");
    }

    #[test]
    fn pk_selects_are_pinned() {
        assert_eq!(
            select_track_id_by_position_sql(),
            "SELECT id FROM tracks WHERE release_id = $1::text::uuid AND medium_no = $2 AND track_no = $3"
        );
        assert_eq!(
            select_track_source_by_pk_sql(),
            "SELECT track_id FROM track_sources WHERE track_id = $1::text::uuid"
        );
    }

    #[test]
    fn zero_rows_classify_by_row_existence() {
        assert_eq!(
            classify_track_zero_rows(false),
            TrackWriteOutcome::FenceRefused
        );
        assert_eq!(classify_track_zero_rows(true), TrackWriteOutcome::Duplicate);
    }

    #[test]
    fn derivation_pairs_content_files_with_recordings() {
        let files = vec![file(0, "content"), file(1, "content")];
        let recordings = vec![
            recording(REC1, "First", Some(1), Some(1)),
            recording(REC2, "Second", Some(1), Some(2)),
        ];
        let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
        assert!(derived.matched);
        assert!(derived.skips.is_empty());
        assert_eq!(
            derived.rows,
            vec![
                TrackRow {
                    release_id: RELEASE,
                    title: "First",
                    medium_no: 1,
                    track_no: 1,
                    mbid: REC1,
                    file_ordinal: 0,
                },
                TrackRow {
                    release_id: RELEASE,
                    title: "Second",
                    medium_no: 1,
                    track_no: 2,
                    mbid: REC2,
                    file_ordinal: 1,
                },
            ]
        );
        for row in &derived.rows {
            assert!(validate_track_row(row).is_ok());
        }
    }

    #[test]
    fn derived_positions_bind_as_postgres_integers() {
        use tokio_postgres::types::{ToSql, Type};

        let files = [file(0, "content")];
        let recordings = [recording(REC1, "First", Some(1), Some(i16::MAX))];
        let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
        let row = &derived.rows[0];
        for (position, expected) in [
            (&row.medium_no as &(dyn ToSql + Sync), 1_i32),
            (&row.track_no as &(dyn ToSql + Sync), 32767_i32),
        ] {
            let mut encoded = Default::default();
            position.to_sql_checked(&Type::INT4, &mut encoded).unwrap();
            assert_eq!(&encoded[..], expected.to_be_bytes().as_slice());
        }
    }

    #[test]
    fn derivation_skips_non_content_files_silently() {
        let files = vec![
            file(0, "par2"),
            file(1, "content"),
            file(2, "nfo"),
            file(3, "archive"),
            file(4, "unknown"),
        ];
        let recordings = vec![recording(REC1, "First", Some(1), Some(1))];
        let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
        assert!(derived.matched);
        assert!(derived.skips.is_empty());
        assert_eq!(derived.rows.len(), 1);
        assert_eq!(derived.rows[0].file_ordinal, 1);
        assert_eq!(derived.rows[0].mbid, REC1);
    }

    #[test]
    fn derivation_pairs_by_ordinal_not_slice_order() {
        let files = vec![file(5, "content"), file(1, "content")];
        let recordings = vec![
            recording(REC1, "First", Some(1), Some(1)),
            recording(REC2, "Second", Some(1), Some(2)),
        ];
        let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
        assert_eq!(derived.rows.len(), 2);
        assert_eq!(derived.rows[0].file_ordinal, 1);
        assert_eq!(derived.rows[0].mbid, REC1);
        assert_eq!(derived.rows[1].file_ordinal, 5);
        assert_eq!(derived.rows[1].mbid, REC2);
    }

    #[test]
    fn derivation_skips_duplicate_positions_without_shifting_pairs() {
        let files: Vec<_> = (0..5).map(|ordinal| file(ordinal, "content")).collect();
        let recordings = [
            recording(REC1, "First", Some(1), Some(1)),
            recording(REC2, "Conflicting recording", Some(1), Some(1)),
            recording(REC1, "Repeated occurrence", Some(1), Some(1)),
            recording(REC2, "Next", Some(1), Some(2)),
            recording(REC1, "Disc two", Some(2), Some(1)),
        ];
        let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
        assert_eq!(
            derived
                .rows
                .iter()
                .map(|row| (row.mbid, row.medium_no, row.track_no, row.file_ordinal))
                .collect::<Vec<_>>(),
            vec![(REC1, 1, 1, 0), (REC2, 1, 2, 3), (REC1, 2, 1, 4)]
        );
        assert_eq!(
            derived.skips,
            vec![
                TrackSkip {
                    index: 1,
                    kind: TrackSkipKind::Recording,
                    reason: "duplicate recording medium/track position",
                },
                TrackSkip {
                    index: 2,
                    kind: TrackSkipKind::Recording,
                    reason: "duplicate recording medium/track position",
                },
            ]
        );
    }

    #[test]
    fn invalid_row_does_not_claim_a_position() {
        let files = [file(0, "content"), file(1, "content")];
        let recordings = [
            recording(REC1, "", Some(1), Some(1)),
            recording(REC2, "Valid", Some(1), Some(1)),
        ];
        let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
        assert_eq!(derived.rows.len(), 1);
        assert_eq!(derived.rows[0].mbid, REC2);
        assert_eq!(derived.rows[0].file_ordinal, 1);
        assert_eq!(
            derived.skips,
            vec![TrackSkip {
                index: 0,
                kind: TrackSkipKind::Recording,
                reason: "recording title missing from match",
            }]
        );
    }

    #[test]
    fn derivation_reports_unpaired_tails_with_reason() {
        let files = vec![file(0, "content")];
        let recordings = vec![
            recording(REC1, "First", Some(1), Some(1)),
            recording(REC2, "Second", Some(1), Some(2)),
        ];
        let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
        assert_eq!(derived.rows.len(), 1);
        assert_eq!(
            derived.skips,
            vec![TrackSkip {
                index: 1,
                kind: TrackSkipKind::Recording,
                reason: "no content file backs this recording",
            }]
        );
        let files = vec![file(0, "content"), file(7, "content")];
        let recordings = vec![recording(REC1, "First", Some(1), Some(1))];
        let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
        assert_eq!(derived.rows.len(), 1);
        assert_eq!(
            derived.skips,
            vec![TrackSkip {
                index: 7,
                kind: TrackSkipKind::File,
                reason: "no recording backs this content file",
            }]
        );
    }

    #[test]
    fn derivation_fails_bad_positions_titles_and_mbids_closed() {
        let files = vec![file(0, "content")];
        for (recording, reason) in [
            (
                recording("not-an-mbid", "First", Some(1), Some(1)),
                "recording mbid must be canonical 8-4-4-4-12 hex",
            ),
            (
                recording(REC1, "First", None, Some(1)),
                "recording medium/track position missing",
            ),
            (
                recording(REC1, "First", Some(1), None),
                "recording medium/track position missing",
            ),
            (
                recording(REC1, "First", Some(0), Some(1)),
                "recording medium/track position must be >= 1",
            ),
            (
                recording(REC1, "First", Some(1), Some(0)),
                "recording medium/track position must be >= 1",
            ),
            (
                recording(REC1, "", Some(1), Some(1)),
                "recording title missing from match",
            ),
            (
                recording(REC1, "   ", Some(1), Some(1)),
                "recording title missing from match",
            ),
            (
                recording(REC1, "First\0track", Some(1), Some(1)),
                "recording title must not contain NUL",
            ),
        ] {
            let recordings = [recording];
            let derived = derive_track_rows(Some(RELEASE), &files, &recordings).unwrap();
            assert!(derived.matched);
            assert!(derived.rows.is_empty(), "{reason}");
            assert_eq!(
                derived.skips,
                vec![TrackSkip {
                    index: 0,
                    kind: TrackSkipKind::Recording,
                    reason,
                }],
                "{reason}"
            );
        }
    }

    #[test]
    fn unmatched_jobs_derive_zero_rows() {
        let files = vec![file(0, "content")];
        let recordings = vec![recording(REC1, "First", Some(1), Some(1))];
        let derived = derive_track_rows(None, &files, &recordings).unwrap();
        assert!(!derived.matched);
        assert!(derived.rows.is_empty());
        assert!(derived.skips.is_empty());
    }

    #[test]
    fn track_source_params_follow_the_declared_order() {
        let encrypted = [3u8, 4];
        let wrap_nonce = [0u8; ENVELOPE_NONCE_BYTES];
        let wrapped = [0u8; ENVELOPE_WRAPPED_DEK_BYTES];
        let payload_nonce = [1u8; ENVELOPE_NONCE_BYTES];
        let params = TrackSourceParams {
            track_id: REC1,
            source_job_id: "job_0123456789abcdef",
            indexer_id: None,
            nzb_ref_encrypted: &encrypted,
            nzb_ref_kek_version: 1,
            nzb_ref_dek_wrapped_nonce: &wrap_nonce,
            nzb_ref_dek_wrapped: &wrapped,
            nzb_ref_payload_nonce: &payload_nonce,
            nzb_ref_payload_format: 1,
        };
        assert_eq!(params.track_id, REC1);
        assert_eq!(params.source_job_id, "job_0123456789abcdef");
        assert_eq!(params.indexer_id, None);
        assert_eq!(params.nzb_ref_encrypted, encrypted.as_slice());
        assert_eq!(params.nzb_ref_kek_version, 1);
        assert_eq!(params.nzb_ref_dek_wrapped_nonce, wrap_nonce.as_slice());
        assert_eq!(params.nzb_ref_dek_wrapped, wrapped.as_slice());
        assert_eq!(params.nzb_ref_payload_nonce, payload_nonce.as_slice());
        assert_eq!(params.nzb_ref_payload_format, 1);
        assert_eq!(TRACK_SOURCE_PARAM_ORDER.len(), 9);
        assert!(validate_track_source_params(&params).is_ok());
        let indexed = TrackSourceParams {
            indexer_id: Some(REC2),
            ..params.clone()
        };
        assert!(validate_track_source_params(&indexed).is_ok());
    }

    #[test]
    fn validate_track_source_params_rejects_each_bad_field() {
        let encrypted = [3u8, 4];
        let empty: [u8; 0] = [];
        let wrap_nonce = [0u8; ENVELOPE_NONCE_BYTES];
        let wrapped = [0u8; ENVELOPE_WRAPPED_DEK_BYTES];
        let payload_nonce = [1u8; ENVELOPE_NONCE_BYTES];
        let base = TrackSourceParams {
            track_id: REC1,
            source_job_id: "job_0123456789abcdef",
            indexer_id: None,
            nzb_ref_encrypted: &encrypted,
            nzb_ref_kek_version: 1,
            nzb_ref_dek_wrapped_nonce: &wrap_nonce,
            nzb_ref_dek_wrapped: &wrapped,
            nzb_ref_payload_nonce: &payload_nonce,
            nzb_ref_payload_format: 1,
        };
        assert!(validate_track_source_params(&base).is_ok());
        for (params, reason) in [
            (
                TrackSourceParams {
                    track_id: "zzz",
                    ..base.clone()
                },
                "track id must be canonical 8-4-4-4-12 hex",
            ),
            (
                TrackSourceParams {
                    source_job_id: "bad job!",
                    ..base.clone()
                },
                "job id must be 1..=64 url-safe chars",
            ),
            (
                TrackSourceParams {
                    indexer_id: Some("zzz"),
                    ..base.clone()
                },
                "indexer id must be canonical 8-4-4-4-12 hex",
            ),
            (
                TrackSourceParams {
                    nzb_ref_encrypted: &empty,
                    ..base.clone()
                },
                "nzb_ref payload must be non-empty",
            ),
            (
                TrackSourceParams {
                    nzb_ref_kek_version: -1,
                    ..base.clone()
                },
                "nzb_ref kek version must be >= 0",
            ),
        ] {
            assert_eq!(
                validate_track_source_params(&params),
                Err(reason),
                "{reason}"
            );
        }
        for len in [0, 11, 13] {
            let short = vec![0u8; len];
            let params = TrackSourceParams {
                nzb_ref_dek_wrapped_nonce: &short,
                ..base.clone()
            };
            assert_eq!(
                validate_track_source_params(&params),
                Err("nzb_ref dek wrap nonce must be 12 bytes"),
                "wrap nonce len {len}"
            );
            let params = TrackSourceParams {
                nzb_ref_payload_nonce: &short,
                ..base.clone()
            };
            assert_eq!(
                validate_track_source_params(&params),
                Err("nzb_ref payload nonce must be 12 bytes"),
                "payload nonce len {len}"
            );
        }
        for len in [0, 47, 49] {
            let bad = vec![0u8; len];
            let params = TrackSourceParams {
                nzb_ref_dek_wrapped: &bad,
                ..base.clone()
            };
            assert_eq!(
                validate_track_source_params(&params),
                Err("nzb_ref wrapped dek must be 48 bytes"),
                "wrapped dek len {len}"
            );
        }
        for format in [i16::MIN, 0, 1, i16::MAX] {
            let params = TrackSourceParams {
                nzb_ref_payload_format: format,
                ..base.clone()
            };
            assert!(
                validate_track_source_params(&params).is_ok(),
                "format {format}"
            );
        }
    }

    #[test]
    fn debug_redacts_envelope_bytes() {
        let encrypted = [0xABu8; 4];
        let wrap_nonce = [0xABu8; ENVELOPE_NONCE_BYTES];
        let wrapped = [0xABu8; ENVELOPE_WRAPPED_DEK_BYTES];
        let payload_nonce = [0xABu8; ENVELOPE_NONCE_BYTES];
        let params = TrackSourceParams {
            track_id: REC1,
            source_job_id: "job_0123456789abcdef",
            indexer_id: None,
            nzb_ref_encrypted: &encrypted,
            nzb_ref_kek_version: 1,
            nzb_ref_dek_wrapped_nonce: &wrap_nonce,
            nzb_ref_dek_wrapped: &wrapped,
            nzb_ref_payload_nonce: &payload_nonce,
            nzb_ref_payload_format: 1,
        };
        let dumped = format!("{params:?}");
        assert!(dumped.contains("job_0123456789abcdef"), "{dumped}");
        assert!(dumped.contains(REC1), "{dumped}");
        assert!(!dumped.contains("171"), "sealed byte leaked: {dumped}");
        assert!(dumped.contains("nzb_ref_encrypted_len"), "{dumped}");
    }
}
