use std::{collections::BTreeMap, fmt};

use crate::{
    audio_classifications::{ClassKind, ClassificationCheckpoint},
    audio_manifest::{AcceptedAudioManifest, AudioHints, AudioSelector},
    audio_positions::prepare_all_local_occurrences,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicationError {
    Identity,
    Mismatch,
    Positions,
    Unfrozen,
}

#[derive(Clone, PartialEq, Eq)]
pub struct PublicationEntry {
    pub audio_ordinal: u32,
    pub release_group_ref: u32,
    pub artist_group_ref: u32,
    pub kind: ClassKind,
    pub medium_no: i32,
    pub track_no: i32,
    pub source_selector: AudioSelector,
    pub hints: AudioHints,
}

impl fmt::Debug for PublicationEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PublicationEntry([redacted])")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct PublicationPlan(Vec<PublicationEntry>);

impl fmt::Debug for PublicationPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PublicationPlan([redacted])")
    }
}

impl PublicationPlan {
    pub fn entries(&self) -> &[PublicationEntry] {
        &self.0
    }
}

pub fn prepare_publication(
    manifest: &AcceptedAudioManifest,
    checkpoint: &ClassificationCheckpoint,
) -> Result<PublicationPlan, PublicationError> {
    if !checkpoint.is_for(manifest.job_id(), manifest.user_id())
        || checkpoint.original_content_sha256() != manifest.original_content_sha256()
    {
        return Err(PublicationError::Identity);
    }
    if manifest.effective_discs().is_none() {
        return Err(PublicationError::Unfrozen);
    }
    let entries = manifest.entries();
    let classified = checkpoint.entries();
    if classified.len() != entries.len() {
        return Err(PublicationError::Mismatch);
    }
    for (entry, row) in entries.iter().zip(classified) {
        if row.audio_ordinal != entry.audio_ordinal
            || row.release_group_ref != entry.release_group_ref
        {
            return Err(PublicationError::Mismatch);
        }
        if row.medium_no <= 0 || row.track_no <= 0 {
            return Err(PublicationError::Positions);
        }
    }
    for row in classified {
        let Some(winner) = row.duplicate_of else {
            continue;
        };
        if winner == 0 || winner >= row.audio_ordinal {
            return Err(PublicationError::Positions);
        }
        let winner_row = &classified[(winner - 1) as usize];
        if winner_row.duplicate_of.is_some()
            || winner_row.release_group_ref != row.release_group_ref
            || (winner_row.medium_no, winner_row.track_no) != (row.medium_no, row.track_no)
        {
            return Err(PublicationError::Positions);
        }
    }
    let mut survivors = BTreeMap::<(u32, i32, i32), u32>::new();
    for row in classified {
        if row.duplicate_of.is_some() {
            continue;
        }
        if survivors
            .insert(
                (row.release_group_ref, row.medium_no, row.track_no),
                row.audio_ordinal,
            )
            .is_some()
        {
            return Err(PublicationError::Positions);
        }
    }
    if classified.iter().any(|row| row.kind == ClassKind::AllLocal) {
        let local =
            prepare_all_local_occurrences(manifest).map_err(|_| PublicationError::Positions)?;
        for (row, expected) in classified.iter().zip(local.entries()) {
            if row.kind == ClassKind::AllLocal
                && (row.medium_no, row.track_no, row.duplicate_of)
                    != (expected.medium_no, expected.track_no, expected.duplicate_of)
            {
                return Err(PublicationError::Positions);
            }
        }
    }
    Ok(PublicationPlan(
        entries
            .iter()
            .zip(classified.iter())
            .filter(|(_, row)| row.duplicate_of.is_none())
            .map(|(entry, row)| PublicationEntry {
                audio_ordinal: row.audio_ordinal,
                release_group_ref: row.release_group_ref,
                artist_group_ref: entry.artist_group_ref,
                kind: row.kind,
                medium_no: row.medium_no,
                track_no: row.track_no,
                source_selector: entry.source_selector.clone(),
                hints: entry.hints.clone(),
            })
            .collect(),
    ))
}
