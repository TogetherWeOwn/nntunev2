use nntune_core::s3_locator::S3MediaMetadata;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaRow<'a> {
    pub format: &'a str,
    pub bitrate: i32,
    pub content_hash: &'a str,
    pub encrypted_s3: Option<&'a S3MediaMetadata>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamProfile {
    Opus64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchLevel {
    Exact,
    Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChosenArtifact<'a> {
    pub content_hash: &'a str,
    pub format: &'a str,
    pub bitrate: i32,
    pub match_level: MatchLevel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceMiss {
    EmptyCandidateSet,
    CrossProfileRefused,
    NoWellFormedCandidate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextAction {
    TranscodeThenRetry,
    RepairCandidates,
}

impl ChoiceMiss {
    pub fn code(self) -> &'static str {
        match self {
            ChoiceMiss::EmptyCandidateSet => "profile_artifact_empty",
            ChoiceMiss::CrossProfileRefused => "profile_artifact_cross_profile",
            ChoiceMiss::NoWellFormedCandidate => "profile_artifact_malformed",
        }
    }

    pub fn next_action(self) -> NextAction {
        match self {
            ChoiceMiss::EmptyCandidateSet | ChoiceMiss::CrossProfileRefused => {
                NextAction::TranscodeThenRetry
            }
            ChoiceMiss::NoWellFormedCandidate => NextAction::RepairCandidates,
        }
    }
}

fn is_well_formed(row: &MediaRow) -> bool {
    if row.format.is_empty() || row.bitrate <= 0 {
        return false;
    }
    let hash = row.content_hash;
    hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn choose_profile_artifact<'a>(
    rows: &[MediaRow<'a>],
    profile: StreamProfile,
) -> Result<ChosenArtifact<'a>, ChoiceMiss> {
    match profile {
        StreamProfile::Opus64 => choose_opus64(rows),
    }
}

fn choose_opus64<'a>(rows: &[MediaRow<'a>]) -> Result<ChosenArtifact<'a>, ChoiceMiss> {
    if rows.is_empty() {
        return Err(ChoiceMiss::EmptyCandidateSet);
    }
    for row in rows {
        if is_well_formed(row) && row.format == "opus" && row.bitrate == 64 {
            return Ok(ChosenArtifact {
                content_hash: row.content_hash,
                format: row.format,
                bitrate: row.bitrate,
                match_level: MatchLevel::Exact,
            });
        }
    }
    for row in rows {
        if is_well_formed(row) && row.format == "opus" {
            return Ok(ChosenArtifact {
                content_hash: row.content_hash,
                format: row.format,
                bitrate: row.bitrate,
                match_level: MatchLevel::Fallback,
            });
        }
    }
    if rows.iter().any(is_well_formed) {
        return Err(ChoiceMiss::CrossProfileRefused);
    }
    Err(ChoiceMiss::NoWellFormedCandidate)
}
