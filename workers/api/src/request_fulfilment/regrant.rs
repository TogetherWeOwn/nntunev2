use nntune_music_source::{FileId, JobId, MusicSource, MusicSourceError as E, SignedLink};

use super::pull::{refuse, retry};
use super::{HandoffError, PulledFile, Regrant};

pub struct SourceRegrant<S>(pub S);

pub fn regrant_error(error: &E) -> HandoffError {
    match error {
        E::Unauthorized => refuse("source_unauthorized"),
        E::NotFound => refuse("source_file_gone"),
        E::BadRequest | E::InvalidInput(_) | E::InvalidConfig(_) => refuse("regrant_refused"),
        E::LinkExpired => retry("link_expired"),
        E::BadResponse(_) => refuse("link_unusable"),
        _ => retry("source_unavailable"),
    }
}

impl<S: MusicSource> Regrant for SourceRegrant<S> {
    async fn regrant(
        &self,
        file: &PulledFile,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError> {
        let job = JobId::parse(&file.source_job_id).map_err(|_| refuse("invalid_source_id"))?;
        let id = FileId::parse(&file.file.file_id).map_err(|_| refuse("invalid_source_id"))?;
        let link = self.0.signed_link(&job, &id, now_unix).await;
        link.map_err(|e| regrant_error(&e))
    }
}
