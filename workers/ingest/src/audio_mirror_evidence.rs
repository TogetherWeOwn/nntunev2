use sha2::{Digest, Sha256};

use crate::{
    audio_classifications::MirrorEvidence, audio_manifest::AcceptedAudioManifest,
    queue::validate_mbid,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorRecording {
    pub recording_mbid: String,
    pub medium_no: i32,
    pub track_no: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorSnapshot {
    pub release_mbid: String,
    pub snapshot_sha256: String,
    pub recordings: Vec<MirrorRecording>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceError {
    Identity,
    Snapshot,
    Digest,
}

pub fn mirror_snapshot_digest(release_mbid: &str, recordings: &[MirrorRecording]) -> String {
    let mut lines: Vec<String> = recordings
        .iter()
        .map(|r| {
            format!(
                "{}|{}|{}",
                r.recording_mbid.to_ascii_lowercase(),
                r.medium_no,
                r.track_no
            )
        })
        .collect();
    lines.sort();
    let mut canonical = format!(
        "nntune-mirror-snapshot-v1\n{}\n",
        release_mbid.to_ascii_lowercase()
    );
    canonical.push_str(&lines.join("\n"));
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    hex::encode(hasher.finalize())
}

fn validate_snapshot(snapshot: &MirrorSnapshot) -> Result<(), EvidenceError> {
    if !validate_mbid(&snapshot.release_mbid) {
        return Err(EvidenceError::Identity);
    }
    if mirror_snapshot_digest(&snapshot.release_mbid, &snapshot.recordings)
        != snapshot.snapshot_sha256
    {
        return Err(EvidenceError::Digest);
    }
    let mut seen = std::collections::BTreeMap::<String, (i32, i32)>::new();
    let mut positions = std::collections::BTreeMap::<(i32, i32), &str>::new();
    for recording in &snapshot.recordings {
        if !validate_mbid(&recording.recording_mbid)
            || recording.medium_no <= 0
            || recording.track_no <= 0
        {
            return Err(EvidenceError::Identity);
        }
        let key = recording.recording_mbid.to_ascii_lowercase();
        let at = (recording.medium_no, recording.track_no);
        if positions
            .insert(at, &recording.recording_mbid)
            .is_some_and(|other| !other.eq_ignore_ascii_case(&recording.recording_mbid))
        {
            return Err(EvidenceError::Snapshot);
        }
        match seen.get(&key) {
            Some(&other) if other != at => return Err(EvidenceError::Snapshot),
            _ => {
                seen.insert(key, at);
            }
        }
    }
    Ok(())
}

pub fn derive_evidence<F>(
    manifest: &AcceptedAudioManifest,
    snapshot_for: F,
) -> Result<Vec<Option<MirrorEvidence>>, EvidenceError>
where
    F: Fn(&str) -> Option<MirrorSnapshot>,
{
    let mut slots: Vec<Option<MirrorEvidence>> = Vec::with_capacity(manifest.entries().len());
    let mut snapshots = std::collections::BTreeMap::new();
    for entry in manifest.entries() {
        let hints = &entry.hints;
        let (Some(recording_mbid), Some(release_mbid)) = (
            hints.recording_mbid.as_deref(),
            hints.release_mbid.as_deref(),
        ) else {
            slots.push(None);
            continue;
        };
        let snapshot = snapshot_for(release_mbid);
        let digest = snapshot.as_ref().map(|s| s.snapshot_sha256.clone());
        if snapshots
            .insert(release_mbid.to_ascii_lowercase(), digest.clone())
            .is_some_and(|previous| previous != digest)
        {
            return Err(EvidenceError::Snapshot);
        }
        let Some(snapshot) = snapshot else {
            slots.push(None);
            continue;
        };
        validate_snapshot(&snapshot)?;
        if !snapshot.release_mbid.eq_ignore_ascii_case(release_mbid) {
            return Err(EvidenceError::Snapshot);
        }
        let position = snapshot
            .recordings
            .iter()
            .find(|r| r.recording_mbid.eq_ignore_ascii_case(recording_mbid))
            .map(|r| (r.medium_no, r.track_no));
        slots.push(position.map(|(medium_no, track_no)| MirrorEvidence {
            recording_mbid: recording_mbid.to_owned(),
            release_mbid: snapshot.release_mbid.to_ascii_lowercase(),
            snapshot_sha256: snapshot.snapshot_sha256.clone(),
            medium_no,
            track_no,
        }));
    }
    Ok(slots)
}
