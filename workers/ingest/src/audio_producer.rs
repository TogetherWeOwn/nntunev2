use std::future::Future;

use crate::{
    audio_grouping::{prepare_manifest, GroupingError},
    audio_manifest::{valid_identity, AcceptedAudioManifest},
    audio_scratch::{ScratchAudioReader, ScratchPrefixStore},
    audio_selection::{extract_hints, AudioSelectionPlan, SelectionError},
    verify::VerifyProgress,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProducerError {
    Identity,
    Selection(SelectionError),
    Grouping(GroupingError),
}

pub struct VerifiedCandidateInput<'a> {
    pub job_id: &'a str,
    pub user_id: &'a str,
    pub original: &'a str,
    pub expected_hash: &'a str,
    pub progress: &'a VerifyProgress,
}

pub async fn accept_verified_manifest<S, D, A>(
    input: VerifiedCandidateInput<'_>,
    store: S,
    deadline: D,
    acceptance: &A,
) -> Result<AcceptedAudioManifest, crate::audio_acceptance::AcceptanceError>
where
    S: ScratchPrefixStore,
    D: Future<Output = ()> + Unpin,
    A: crate::audio_acceptance::ManifestAcceptanceStore,
{
    crate::audio_acceptance::accept_manifest(
        acceptance,
        input.job_id,
        input.user_id,
        input.expected_hash,
        || prepare_verified_candidate(input, store, deadline),
    )
    .await
}

pub async fn prepare_verified_candidate<S: ScratchPrefixStore, D: Future<Output = ()> + Unpin>(
    input: VerifiedCandidateInput<'_>,
    store: S,
    deadline: D,
) -> Result<AcceptedAudioManifest, ProducerError> {
    if !valid_identity(input.job_id, input.user_id, input.expected_hash) {
        return Err(ProducerError::Identity);
    }
    if !input.progress.repair_set_ids.is_empty() {
        return Err(ProducerError::Selection(SelectionError::Identity));
    }
    let plan = AudioSelectionPlan::from_original(input.original, input.expected_hash)
        .map_err(ProducerError::Selection)?;
    let mut reader = ScratchAudioReader::bind(
        input.job_id,
        input.original,
        input.expected_hash,
        input.progress,
        store,
        deadline,
    )
    .map_err(ProducerError::Selection)?;
    let extracted = extract_hints(&plan, &mut reader)
        .await
        .map_err(ProducerError::Selection)?;
    prepare_manifest(input.job_id, input.user_id, &plan, extracted).map_err(ProducerError::Grouping)
}
