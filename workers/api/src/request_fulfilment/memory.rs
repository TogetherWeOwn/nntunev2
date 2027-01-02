use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::poll_fn;
use std::task::{Poll, Waker};

use nntune_music_source::{
    FetchJob, FetchRequest, FileId, JobId, JobState, MatchOutcome, MusicSource, MusicSourceError,
    ReviewReason, SearchQuery, SignedLink, SourceTrack, StartId,
};

use super::{
    Checked, FulfilmentJob, FulfilmentStore, HandoffError, IngestHandoff, IngestStatus, Mirror,
    Origin, PulledFile, State, StoreError, Target, TargetHints, VerifiedFile,
};

/// One database connection. It answers asks in the order they were sent, so an ask that nobody
/// polls holds back every later one. PostgreSQL does this once an ask's rows fill its buffer.
#[derive(Default)]
pub struct Connection {
    sent: Cell<u32>,
    open: RefCell<VecDeque<(u32, Waker)>>,
}

impl Connection {
    async fn answer(&self) {
        let turn = Turn(self, self.sent.replace(self.sent.get() + 1));
        let mut sent = false;
        poll_fn(|cx| {
            let mut open = self.open.borrow_mut();
            if !std::mem::replace(&mut sent, true) {
                open.push_back((turn.1, cx.waker().clone()));
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if open.front().is_some_and(|(first, _)| *first != turn.1) {
                return Poll::Pending;
            }
            Poll::Ready(())
        })
        .await
    }
}

/// An ask's place in the order. An ask that is answered or dropped gives it up.
struct Turn<'a>(&'a Connection, u32);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut open = self.0.open.borrow_mut();
        open.retain(|(ask, _)| *ask != self.1);
        if let Some((_, next)) = open.front() {
            next.wake_by_ref();
        }
    }
}

/// `track` under its own barcode, as `id@upc/disc`.
fn barcode_key(track: &SourceTrack) -> Option<String> {
    let upc = track.upc.as_ref()?.as_str();
    let disc = track.disc_number.unwrap_or(0);
    Some(format!("{}@{upc}/{disc}", track.source_id))
}

#[derive(Default)]
pub struct MemoryMirror {
    /// Set to answer as one connection does. Otherwise every ask is answered at once.
    pub connection: Option<Connection>,
    pub hints: BTreeMap<String, TargetHints>,
    /// By source id, or by `id@upc/disc`. As in `match_track`, only a barcode
    /// gives a [`MatchOutcome::Match`], so one under a bare id is ignored.
    pub outcomes: BTreeMap<String, MatchOutcome>,
    pub reject_albums: bool,
    pub album_edition: Option<super::AlbumMatch>,
    pub carriers: Vec<String>,
    /// By `id@upc/disc`.
    pub barcodes: BTreeMap<String, MatchOutcome>,
    pub albums: BTreeMap<String, MatchOutcome>,
    pub other_editions: BTreeSet<String>,
    pub tracklist: Option<nntune_music_source::MbTracklist>,
    /// Claimed codes the mirror says name something else.
    pub misnamed: Vec<super::placement::Code>,
}

impl MemoryMirror {
    async fn ask(&self) {
        if let Some(connection) = &self.connection {
            connection.answer().await;
        }
    }
}

impl Mirror for MemoryMirror {
    async fn target_hints(&self, target: &Target) -> Result<Option<TargetHints>, StoreError> {
        self.ask().await;
        Ok(self.hints.get(&target.mbid).cloned())
    }

    async fn match_track(&self, track: &SourceTrack) -> Result<MatchOutcome, StoreError> {
        self.ask().await;
        let fallback = MatchOutcome::NeedsReview {
            reasons: vec![ReviewReason::NoCandidate],
        };
        let by_barcode = barcode_key(track).and_then(|k| self.outcomes.get(&k));
        let by_id = self.outcomes.get(track.source_id.as_str());
        let by_id = by_id.filter(|m| !matches!(m, MatchOutcome::Match { .. }));
        Ok(by_barcode.or(by_id).cloned().unwrap_or(fallback))
    }

    async fn target_carries(
        &self,
        target: &Target,
        _: &nntune_music_source::SourceTrack,
    ) -> Result<bool, StoreError> {
        self.ask().await;
        Ok(self.carriers.contains(&target.mbid))
    }

    async fn album_at(
        &self,
        _: &Target,
        track: &SourceTrack,
    ) -> Result<Option<MatchOutcome>, StoreError> {
        self.ask().await;
        Ok(self.albums.get(track.source_id.as_str()).cloned())
    }

    async fn barcode_at(
        &self,
        _: &Target,
        track: &SourceTrack,
    ) -> Result<Option<MatchOutcome>, StoreError> {
        self.ask().await;
        Ok(barcode_key(track).and_then(|k| self.barcodes.get(&k).cloned()))
    }

    async fn other_edition(&self, _: &Target, track: &SourceTrack) -> Result<bool, StoreError> {
        self.ask().await;
        Ok(self.other_editions.contains(track.source_id.as_str()))
    }

    async fn tracklist_without_isrcs(
        &self,
        _: &Target,
    ) -> Result<Option<nntune_music_source::MbTracklist>, StoreError> {
        self.ask().await;
        Ok(self.tracklist.clone())
    }

    async fn tracklist(
        &self,
        _: &Target,
    ) -> Result<Option<nntune_music_source::MbTracklist>, StoreError> {
        self.ask().await;
        Ok(self.tracklist.clone())
    }

    async fn album_files_match(
        &self,
        release: &str,
        files: &[nntune_music_source::JobFile],
    ) -> Result<Option<super::AlbumMatch>, StoreError> {
        self.ask().await;
        if let Some(edition) = &self.album_edition {
            return Ok(Some(edition.clone()));
        }
        let positions = |f: &nntune_music_source::JobFile| Some((f.disc_number?, f.track_number?));
        let matched = (!self.reject_albums && !files.is_empty()).then(|| super::AlbumMatch {
            release_mbid: release.to_owned(),
            same_edition: true,
            positions: files.iter().filter_map(positions).collect(),
        });
        Ok(matched)
    }

    async fn misnamed(
        &self,
        codes: &[super::placement::Code],
    ) -> Result<Vec<super::placement::Code>, StoreError> {
        self.ask().await;
        Ok(codes
            .iter()
            .filter(|c| self.misnamed.contains(c))
            .cloned()
            .collect())
    }
}

#[derive(Default)]
pub struct MemoryStore {
    #[cfg(test)]
    pub reload: Option<Connection>,
    jobs: RefCell<BTreeMap<String, FulfilmentJob>>,
    notices: RefCell<Vec<String>>,
    joined: RefCell<BTreeMap<String, Vec<String>>>,
    fulfilled: RefCell<Vec<String>>,
    pub race_after_get: std::cell::Cell<bool>,
    /// Nobody waits on any job any more.
    pub unwanted: std::cell::Cell<bool>,
    pub calls: RefCell<Vec<&'static str>>,
    #[cfg(test)]
    pub(super) fail_due: std::cell::Cell<bool>,
}

impl MemoryStore {
    pub fn job(&self, request_id: &str) -> Option<FulfilmentJob> {
        self.jobs.borrow().get(request_id).cloned()
    }
    pub fn notices(&self) -> Vec<String> {
        self.notices.borrow().clone()
    }
    pub fn fulfilled(&self) -> Vec<String> {
        self.fulfilled.borrow().clone()
    }
}

impl FulfilmentStore for MemoryStore {
    async fn insert(&self, job: &FulfilmentJob) -> Result<bool, StoreError> {
        self.calls.borrow_mut().push("insert");
        let mut jobs = self.jobs.borrow_mut();
        let mut joined = self.joined.borrow_mut();
        let id = &job.request_id;
        let same = |j: &FulfilmentJob| {
            j.target.kind == job.target.kind && j.target.mbid.eq_ignore_ascii_case(&job.target.mbid)
        };
        let auto = job.origin == Origin::AutoPopular;
        if jobs.contains_key(id)
            || joined.values().flatten().any(|r| r == id)
            || (auto && !super::is_edition_repair(job) && jobs.values().any(same))
        {
            return Ok(false);
        }
        let live = jobs
            .values_mut()
            .find(|j| same(j) && !matches!(j.state, State::Playable | State::Failed { .. }));
        if let Some(live) = live {
            if auto {
                return Ok(false);
            }
            live.origin = Origin::Human;
            live.priority = live.priority.max(job.priority);
            let unreserved = live.state.as_str() == "fetching" && !live.state.holds_source_slot();
            if unreserved {
                live.state = State::Matching;
            }
            let list = joined.entry(live.request_id.clone()).or_default();
            list.push(id.clone());
            return Ok(true);
        }
        if !auto {
            joined.insert(id.clone(), vec![id.clone()]);
        }
        jobs.insert(id.clone(), job.clone());
        Ok(true)
    }

    async fn get(&self, request_id: &str) -> Result<Option<FulfilmentJob>, StoreError> {
        let job = self.job(request_id);
        let mut jobs = self.jobs.borrow_mut();
        if let (true, Some(j)) = (self.race_after_get.take(), jobs.get_mut(request_id)) {
            j.version += 1;
        }
        Ok(job)
    }

    async fn job_for_request(&self, request_id: &str) -> Result<Option<FulfilmentJob>, StoreError> {
        #[cfg(test)]
        if let Some(connection) = &self.reload {
            connection.answer().await;
        }
        let joined = self.joined.borrow();
        let serving = joined
            .iter()
            .find(|(_, ids)| ids.iter().any(|id| id == request_id));
        Ok(self.job(serving.map_or(request_id, |(job, _)| job.as_str())))
    }

    async fn due(&self, now: i64, limit: usize) -> Result<Vec<FulfilmentJob>, StoreError> {
        #[cfg(test)]
        self.calls.borrow_mut().push("due");
        #[cfg(test)]
        if self.fail_due.get() {
            return Err(StoreError);
        }
        let parked =
            |j: &FulfilmentJob| super::is_follow_up(j) && matches!(j.state, State::Failed { .. });
        let ready = |j: &&FulfilmentJob| j.due_at <= now && j.state.is_workable() && !parked(j);
        let js = self.jobs.borrow();
        let mut due: Vec<_> = js.values().filter(ready).cloned().collect();
        let moving =
            |j: &FulfilmentJob| matches!(j.state, State::Pulling { .. } | State::Ingesting { .. });
        let late = |j: &FulfilmentJob| !(j.state.holds_source_slot() || moving(j));
        let rank = |j: &FulfilmentJob| (std::cmp::Reverse(j.priority), j.due_at, j.created_at);
        due.sort_by_key(|j| (late(j), rank(j)));
        due.truncate(limit);
        Ok(due)
    }

    async fn still_wanted(&self, _: &str) -> Result<bool, StoreError> {
        Ok(!self.unwanted.get())
    }

    async fn has_job_for_target(&self, target: &Target) -> Result<bool, StoreError> {
        Ok(self.jobs.borrow().values().any(|j| {
            j.target.kind == target.kind && j.target.mbid.eq_ignore_ascii_case(&target.mbid)
        }))
    }

    async fn unfinished_for(&self, targets: &[Target]) -> Result<Vec<FulfilmentJob>, StoreError> {
        let wanted = |j: &&FulfilmentJob| {
            targets
                .iter()
                .any(|t| j.target.kind == t.kind && j.target.mbid.eq_ignore_ascii_case(&t.mbid))
        };
        let jobs = self.jobs.borrow();
        let unfinished = |j: &&FulfilmentJob| j.state != State::Playable;
        Ok(jobs
            .values()
            .filter(wanted)
            .filter(unfinished)
            .cloned()
            .collect())
    }

    async fn auto_popular_since(&self, since: i64) -> Result<u32, StoreError> {
        self.calls.borrow_mut().push("count");
        let js = self.jobs.borrow();
        let fed = |j: &&FulfilmentJob| j.request_id.starts_with("auto-popular.");
        let recent = |j: &&FulfilmentJob| j.created_at > since;
        Ok(js.values().filter(fed).filter(recent).count() as u32)
    }

    async fn source_slots_held(&self) -> Result<u32, StoreError> {
        let js = self.jobs.borrow();
        Ok(js.values().filter(|j| j.state.holds_source_slot()).count() as u32)
    }

    async fn source_starts(&self) -> Result<Vec<StartId>, StoreError> {
        let js = self.jobs.borrow();
        Ok(js.values().filter_map(|j| j.source_start.clone()).collect())
    }

    async fn jobs_pulling(&self) -> Result<u32, StoreError> {
        let js = self.jobs.borrow();
        let pulling = |j: &&FulfilmentJob| {
            matches!(j.state, State::Pulling { .. })
                && j.last_error.as_deref() != Some(super::DIGEST_RESERVED)
        };
        Ok(js.values().filter(pulling).count() as u32)
    }

    async fn jobs_waiting_above(&self, priority: i16) -> Result<u32, StoreError> {
        let js = self.jobs.borrow();
        let waiting = |j: &&FulfilmentJob| {
            let unslotted = matches!(j.state, State::Queued | State::Matching)
                || (j.state.as_str() == "fetching" && !j.state.holds_source_slot());
            j.priority > priority && unslotted
        };
        Ok(js.values().filter(waiting).count() as u32)
    }

    async fn find_by_source_job(
        &self,
        source_job_id: &str,
    ) -> Result<Option<FulfilmentJob>, StoreError> {
        let (js, id) = (self.jobs.borrow(), Some(source_job_id));
        Ok(js.values().find(|j| j.state.source_job_id() == id).cloned())
    }

    async fn save(&self, job: &FulfilmentJob, expected_version: u64) -> Result<bool, StoreError> {
        let mut jobs = self.jobs.borrow_mut();
        let Some(current) = jobs.get(&job.request_id) else {
            return Ok(false);
        };
        let replan = current.state == State::Matching && current.origin != job.origin;
        if current.version != expected_version || replan {
            return Ok(false);
        }
        let became_playable = job.state == State::Playable && current.state != State::Playable;
        let human = current.origin == Origin::Human;
        let saved = FulfilmentJob {
            origin: if human { Origin::Human } else { job.origin },
            priority: current.priority.max(job.priority),
            version: expected_version + 1,
            ..job.clone()
        };
        jobs.insert(job.request_id.clone(), saved);
        if became_playable {
            let joined = self.joined.borrow();
            for id in joined.get(&job.request_id).into_iter().flatten() {
                self.fulfilled.borrow_mut().push(id.clone());
                self.notices.borrow_mut().push(id.clone());
            }
        }
        Ok(true)
    }

    async fn held(&self, limit: usize) -> Result<Vec<FulfilmentJob>, StoreError> {
        let (jobs, joined) = (self.jobs.borrow(), self.joined.borrow());
        let waited_on =
            |j: &&FulfilmentJob| joined.get(&j.request_id).is_some_and(|r| !r.is_empty());
        let resting = |j: &&FulfilmentJob| {
            matches!(j.state, State::NeedsReview { .. } | State::Failed { .. })
        };
        let mut held: Vec<_> = jobs
            .values()
            .filter(resting)
            .filter(waited_on)
            .cloned()
            .collect();
        let key = |j: &FulfilmentJob| {
            let at = j.settle.as_ref().map_or(j.created_at, |s| s.at);
            (at, j.created_at, j.request_id.clone())
        };
        held.sort_by_key(key);
        held.truncate(limit);
        Ok(held)
    }

    async fn walked(&self, walked: &[FulfilmentJob]) -> Result<(), StoreError> {
        let mut jobs = self.jobs.borrow_mut();
        for job in walked {
            if let Some(stored) =
                (jobs.get_mut(&job.request_id)).filter(|j| j.version == job.version)
            {
                stored.settle = job.settle.clone();
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeIngest {
    pub submitted: RefCell<Vec<PulledFile>>,
    pub stage_submissions: bool,
    pub unstaged: RefCell<Vec<String>>,
    pub outcome: Option<IngestStatus>,
    pub pending: Vec<String>,
    pub broken: Vec<String>,
    pub stalled: Vec<String>,
    pub poll_errors: RefCell<Vec<HandoffError>>,
    pub audio_error: std::cell::Cell<Option<HandoffError>>,
    pub approval_error: std::cell::Cell<Option<HandoffError>>,
    pub reserved: RefCell<Vec<String>>,
    pub checked: RefCell<Vec<String>>,
    pub invalid: Vec<String>,
    /// What each file says it is, by file id; a file not listed says nothing.
    pub heard: BTreeMap<String, nntune_music_source::HeardTrack>,
    /// Each file's comments after its title, by file id.
    pub tags: BTreeMap<String, Vec<(String, String)>>,
    /// Each file's exact decoded audio, by file id; a file not listed has none.
    pub decoded: BTreeMap<String, super::import::Decoded>,
    /// The audio approved at each position, by release.
    pub approved: BTreeMap<String, Vec<super::placement::Reference>>,
    /// Tickets made playable; a submitted ticket is held until released.
    pub released: RefCell<Vec<String>>,
    /// A catalogue change holds the placement gate: releases are refused.
    pub gate_closed: std::cell::Cell<bool>,
    /// The ticket already holding each file's position, by file id, such as
    /// an owner's upload: the file is bound to it unheard, and the audio it
    /// holds is that file id's `decoded` audio.
    pub held: BTreeMap<String, String>,
    /// The releases the catalogue plays, as [`super::IngestHandoff::playing`]
    /// and [`super::IngestHandoff::positions`] read them.
    pub catalogue: Vec<Playing>,
    /// Releases whose positions cannot be read, as when a writer holds their
    /// rows past the read's deadline.
    pub unreadable: Vec<String>,
}

/// A release of the owner's in the catalogue: the recording each released
/// track plays, by disc and track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playing {
    pub release: String,
    pub positions: BTreeMap<(u32, u32), String>,
}

impl IngestHandoff for FakeIngest {
    async fn check(&self, file: &PulledFile) -> Result<Option<VerifiedFile>, HandoffError> {
        let published = self
            .submitted
            .borrow()
            .iter()
            .any(|f| ticket(f) == ticket(file));
        if published {
            return Ok(None);
        }
        let id = &file.file.file_id;
        if self.invalid.contains(id) {
            return Err(super::pull::refuse("fulfilment_invalid_flac"));
        }
        let bytes = file
            .file
            .bytes
            .ok_or(super::pull::refuse("file_size_unknown"))?;
        self.checked.borrow_mut().push(id.clone());
        let sha256 = file.file.sha256.clone().unwrap_or_else(|| "cd".repeat(32));
        Ok(Some(VerifiedFile { bytes, sha256 }))
    }

    async fn check_heard(&self, file: &PulledFile) -> Result<Checked, HandoffError> {
        let id = &file.file.file_id;
        if let Some(ticket) = self.held.get(id) {
            return Ok(Checked::Serving(ticket.clone()));
        }
        let heard = self.heard.get(id).cloned().unwrap_or_default();
        let tags = self.tags.get(id).cloned().unwrap_or_default();
        let title = heard.title.map(|t| ("TITLE".to_owned(), t));
        let shown = super::placement::Delivered {
            audio: self.decoded.get(id).copied(),
            tags: title.into_iter().chain(tags).collect(),
            length_ms: heard.length_ms,
            sounds_like: None,
        };
        Ok(match self.check(file).await? {
            Some(verified) => Checked::Heard(verified, shown),
            None => Checked::Serving(ticket(file)),
        })
    }

    async fn approved(
        &self,
        release_mbid: &str,
    ) -> Result<Vec<super::placement::Reference>, HandoffError> {
        if let Some(error) = self.approval_error.take() {
            return Err(error);
        }
        Ok(self.approved.get(release_mbid).cloned().unwrap_or_default())
    }

    async fn audio(&self, ticket_id: &str) -> Result<Option<super::import::Decoded>, HandoffError> {
        if let Some(error) = self.audio_error.take() {
            return Err(error);
        }
        let submitted = self.submitted.borrow();
        let published = (submitted.iter()).find(|f| ticket(f) == ticket_id);
        let held = self.held.iter().find(|(_, t)| *t == ticket_id);
        let id = (published.map(|f| &f.file.file_id)).or(held.map(|(id, _)| id));
        Ok(id.and_then(|id| self.decoded.get(id).copied()))
    }

    async fn submit(
        &self,
        file: &PulledFile,
    ) -> Result<(String, Option<super::Staged>), HandoffError> {
        if file.file.proof.is_none() {
            return Err(super::pull::refuse("fulfilment_proof_missing"));
        }
        let hex = |d: &str| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit());
        if file.file.bytes.is_none() || !file.file.sha256.as_deref().is_none_or(hex) {
            let code = "unverifiable_file";
            return Err(HandoffError {
                retryable: false,
                code,
            });
        }
        if self.stalled.contains(&file.file.file_id) {
            std::future::pending::<()>().await;
        }
        if self.reserved.borrow().contains(&file.file.file_id) {
            return Err(super::pull::retry(super::DIGEST_RESERVED));
        }
        let mut submitted = self.submitted.borrow_mut();
        if !submitted.iter().any(|f| ticket(f) == ticket(file)) {
            submitted.push(file.clone());
        }
        let staged = self.stage_submissions.then(|| super::Staged {
            import: ticket(file),
            covers: Vec::new(),
        });
        Ok((ticket(file), staged))
    }

    async fn unstage(&self, tickets: &[String]) -> Result<(), HandoffError> {
        self.unstaged.borrow_mut().extend_from_slice(tickets);
        Ok(())
    }

    async fn poll(&self, ticket_id: &str) -> Result<IngestStatus, HandoffError> {
        let submitted = self.submitted.borrow();
        let known = submitted.iter().any(|f| ticket(f) == ticket_id)
            || self.held.values().any(|t| t == ticket_id);
        if let Some(e) = self.poll_errors.borrow_mut().pop() {
            return Err(e);
        }
        let has = |l: &Vec<String>| l.iter().any(|f| ticket_id.ends_with(&format!(":{f}")));
        if has(&self.broken) {
            return Err(HandoffError {
                retryable: false,
                code: "ingest_rejected",
            });
        }
        let waits = has(&self.pending);
        let outcome = self.outcome.clone().unwrap_or(IngestStatus::Playable);
        let outcome = if waits {
            IngestStatus::Pending
        } else {
            outcome
        };
        known.then_some(outcome).ok_or(HandoffError {
            retryable: false,
            code: "unknown_ticket",
        })
    }
    async fn playing(
        &self,
        wanted: &[(Target, Option<String>)],
        limit: usize,
    ) -> Result<Vec<Vec<String>>, HandoffError> {
        let next = |(target, after): &(Target, Option<String>)| {
            let plays = |p: &&Playing| {
                let it = |mbid: &str| mbid.eq_ignore_ascii_case(&target.mbid);
                it(&p.release) || p.positions.values().any(|r| it(r))
            };
            let mut releases: Vec<String> = (self.catalogue.iter())
                .filter(plays)
                .map(|p| p.release.to_ascii_lowercase())
                .filter(|r| after.as_ref().is_none_or(|a| r > a))
                .collect();
            releases.sort();
            releases.dedup();
            releases.truncate(limit);
            releases
        };
        Ok(wanted.iter().map(next).collect())
    }
    async fn positions(
        &self,
        release: &str,
    ) -> Result<Option<BTreeMap<(u32, u32), String>>, HandoffError> {
        if (self.unreadable.iter()).any(|r| r.eq_ignore_ascii_case(release)) {
            return Err(super::pull::retry("fulfilment_writer_timed_out"));
        }
        let found = (self.catalogue.iter()).find(|p| p.release.eq_ignore_ascii_case(release));
        Ok(found.map(|p| p.positions.clone()))
    }
    async fn release(&self, _: &str, entries: &[super::Entry]) -> Result<(), HandoffError> {
        if self.gate_closed.get() {
            return Err(super::pull::retry(super::transitions::PLACEMENT_CLOSED));
        }
        let mut released = self.released.borrow_mut();
        for entry in entries {
            if !released.contains(&entry.ticket) {
                released.push(entry.ticket.clone());
            }
        }
        Ok(())
    }
}

fn ticket(file: &PulledFile) -> String {
    format!("{}:{}", file.request_id, file.file.file_id)
}

#[derive(Default)]
pub struct MemorySource {
    pub results: BTreeMap<String, Vec<SourceTrack>>,
    pub started: RefCell<Vec<FetchRequest>>,
    pub jobs: RefCell<BTreeMap<String, FetchJob>>,
    pub errors: RefCell<Vec<MusicSourceError>>,
    pub start_errors: RefCell<Vec<MusicSourceError>>,
    pub status_errors: RefCell<Vec<MusicSourceError>>,
    pub crash_after_start: std::cell::Cell<bool>,
    pub link_errors: RefCell<BTreeMap<String, MusicSourceError>>,
    pub links: RefCell<Vec<(String, u64)>>,
    pub link_expiry: Option<u64>,
    pub searches: RefCell<Vec<SearchQuery>>,
}

impl MusicSource for MemorySource {
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SourceTrack>, MusicSourceError> {
        self.searches.borrow_mut().push(query.clone());
        if let Some(e) = self.errors.borrow_mut().pop() {
            return Err(e);
        }
        let key = match query {
            SearchQuery::Isrc(v) => v.as_str().to_owned(),
            SearchQuery::Upc(v) => v.as_str().to_owned(),
            SearchQuery::ArtistTitle { artist, title } => format!("{artist}/{title}"),
        };
        Ok(self.results.get(&key).cloned().unwrap_or_default())
    }

    async fn start_fetch(&self, request: &FetchRequest) -> Result<FetchJob, MusicSourceError> {
        if let Some(e) = self.start_errors.borrow_mut().pop() {
            return Err(e);
        }
        self.started.borrow_mut().push(request.clone());
        assert!(!self.crash_after_start.take(), "tick died after the start");
        let job = FetchJob {
            job_id: JobId::parse(&format!("sj-{}", request.client_ref))?,
            kind: request.kind,
            source_id: request.source_id.clone(),
            state: JobState::Running,
        };
        let mut jobs = self.jobs.borrow_mut();
        let held = jobs.entry(job.job_id.to_string()).or_insert(job.clone());
        match (held.kind, &held.source_id) == (job.kind, &job.source_id) {
            true => Ok(held.clone()),
            false => Err(MusicSourceError::BadResponse(
                "job does not match the request",
            )),
        }
    }

    async fn job_status(&self, job: &JobId) -> Result<FetchJob, MusicSourceError> {
        if let Some(e) = self.status_errors.borrow_mut().pop() {
            return Err(e);
        }
        let jobs = self.jobs.borrow();
        jobs.get(job.as_str())
            .cloned()
            .ok_or(MusicSourceError::NotFound)
    }

    async fn signed_link(
        &self,
        job: &JobId,
        file: &FileId,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, MusicSourceError> {
        let now_unix = now_unix();
        self.links.borrow_mut().push((file.to_string(), now_unix));
        if let Some(e) = self.link_errors.borrow_mut().remove(file.as_str()) {
            return Err(e);
        }
        let jobs = self.jobs.borrow();
        let listed = match jobs.get(job.as_str()).map(|j| &j.state) {
            Some(JobState::Completed { files }) => files.iter().any(|f| &f.file_id == file),
            _ => false,
        };
        if !listed {
            return Err(MusicSourceError::NotFound);
        }
        Ok(SignedLink {
            url: format!("https://source.invalid/{job}/{file}?sig=secret-token"),
            expires_at_unix: self.link_expiry.unwrap_or(now_unix + 60),
        })
    }
}
