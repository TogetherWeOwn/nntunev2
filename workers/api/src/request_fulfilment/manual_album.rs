//! The owner supplies a whole album by hand when the source cannot (N12, N17).
//!
//! Each upload names the intended release, and every file must carry that
//! release and the recording MusicBrainz lists at the file's own disc and track.
//! Files are held until the album is complete, then become playable together and
//! complete every request still waiting for the album, once each.

use nntune_ingest::audio_manifest::AudioHints;

use super::{FulfilmentJob, FulfilmentStore, State, StoreError, Target, TargetKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReleaseTrack {
    pub(crate) disc: u32,
    pub(crate) track: u32,
    pub(crate) recording: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) album: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The file is tagged for another release, such as the clean or explicit edition.
    WrongEdition,
    /// The release has no such position, or another recording sits there.
    NotOnRelease,
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
impl Refusal {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::WrongEdition => "wrong_edition",
            Self::NotOnRelease => "not_on_release",
        }
    }
}

/// Finds the position an uploaded file fills on the intended release.
pub(crate) fn place<'a>(
    release: &str,
    tracklist: &'a [ReleaseTrack],
    tags: &AudioHints,
) -> Result<&'a ReleaseTrack, Refusal> {
    let same = |tag: &Option<String>, mbid: &str| {
        tag.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(mbid))
    };
    if !same(&tags.release_mbid, release) {
        return Err(Refusal::WrongEdition);
    }
    let number = |n: Option<i32>| n.and_then(|n| u32::try_from(n).ok());
    let disc = match tags.disc_no {
        None => 1,
        Some(_) => number(tags.disc_no).ok_or(Refusal::NotOnRelease)?,
    };
    let track = number(tags.track_no).ok_or(Refusal::NotOnRelease)?;
    tracklist
        .iter()
        .find(|t| (t.disc, t.track) == (disc, track) && same(&tags.recording_mbid, &t.recording))
        .ok_or(Refusal::NotOnRelease)
}

/// Positions of the release that no held or published file fills yet.
pub(crate) fn missing<T>(tracklist: &[ReleaseTrack], filled: &[Option<T>]) -> Vec<(u32, u32)> {
    tracklist
        .iter()
        .zip(filled)
        .filter(|(_, filled)| filled.is_none())
        .map(|(t, _)| (t.disc, t.track))
        .collect()
}

/// Completes every request waiting for this album: a request for the release
/// itself or for a recording on it. A job the source is still delivering
/// finishes on its own, because its files find these positions already serving.
pub(crate) async fn complete_waiting<S: FulfilmentStore>(
    store: &S,
    release: &str,
    tracklist: &[ReleaseTrack],
    now: i64,
) -> Result<Vec<String>, StoreError> {
    let target = |kind, mbid: &str| Target {
        kind,
        mbid: mbid.to_ascii_lowercase(),
    };
    let mut targets = vec![target(TargetKind::Release, release)];
    targets.extend(
        tracklist
            .iter()
            .map(|t| target(TargetKind::Recording, &t.recording)),
    );
    let mut completed = Vec::new();
    for job in store.unfinished_for(&targets).await? {
        if matches!(
            job.state,
            State::Fetching { .. } | State::Pulling { .. } | State::Ingesting { .. }
        ) {
            continue;
        }
        let version = job.version;
        let done = FulfilmentJob {
            state: State::Playable,
            attempts: 0,
            due_at: now,
            updated_at: now,
            last_error: None,
            ..job
        };
        if store.save(&done, version).await? {
            completed.push(done.request_id);
        }
    }
    Ok(completed)
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) mod worker {
    use futures_util::stream;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use worker::Env;

    use super::{complete_waiting, missing, place, ReleaseTrack};
    use crate::request_fulfilment::{
        mirror::PgMirror,
        postgres::PgFulfilmentStore,
        pull::hex,
        runtime_ingest::{clock, ProgrammaticSink, Tags},
        VerifiedFile,
    };
    use crate::worker_entry::connect_fulfilment;

    pub(crate) const PREFIX: &str = "/v1/admin/albums/";
    /// One collected track must fit in the Worker's memory next to its sealed parts.
    pub(crate) const TRACK_BODY_CAP: usize = 64 * 1024 * 1024;

    pub(crate) enum Route<'a> {
        Track(&'a str),
        Complete(&'a str),
    }

    pub(crate) fn route<'a>(method: &str, path: &'a str) -> Option<Route<'a>> {
        let (release, action) = path.strip_prefix(PREFIX)?.split_once('/')?;
        if !crate::meter_sink::is_uuid_shaped(release)
            || release.bytes().any(|b| b.is_ascii_uppercase())
        {
            return None;
        }
        match (method, action) {
            ("PUT", "tracks") => Some(Route::Track(release)),
            ("POST", "complete") => Some(Route::Complete(release)),
            _ => None,
        }
    }

    pub(crate) fn owner(env: &Env) -> Option<String> {
        crate::ingest_session_stage_policy::worker::secret(env, "REQUEST_FULFILMENT_OWNER_ID")
            .map(|owner| owner.to_string())
    }

    pub(crate) enum Failure {
        NotTaggedFlac,
        Refused(&'static str, Value),
        Unavailable,
    }

    async fn tracklist(env: &Env, release: &str) -> Result<Vec<ReleaseTrack>, Failure> {
        let (_, mirror) = connect_fulfilment(env).await.map_err(unavailable)?;
        let tracks = PgMirror::new(mirror)
            .release_tracklist(release)
            .await
            .map_err(|_| Failure::Unavailable)?;
        match tracks.is_empty() {
            true => Err(Failure::Refused("unknown_release", json!({}))),
            false => Ok(tracks),
        }
    }

    fn tags(release: &str, track: &ReleaseTrack) -> Tags {
        Tags {
            release: release.to_owned(),
            recording: track.recording.clone(),
            disc: i32::try_from(track.disc).unwrap_or(i32::MAX),
            track: i32::try_from(track.track).unwrap_or(i32::MAX),
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
        }
    }

    fn unavailable<E>(_: E) -> Failure {
        Failure::Unavailable
    }

    async fn sink<'a>(env: &'a Env, owner: &str) -> Result<ProgrammaticSink<'a>, Failure> {
        ProgrammaticSink::connect(env, owner)
            .await
            .map_err(|_| Failure::Unavailable)
    }

    /// Holds one file of the album. Uploading a held position again changes nothing.
    pub(crate) async fn upload_track(
        env: &Env,
        owner: &str,
        release: &str,
        body: Vec<u8>,
    ) -> Result<Value, Failure> {
        let prefix = &body[..body
            .len()
            .min(nntune_ingest::audio_tags::MAX_TAG_PREFIX_BYTES)];
        let hints = nntune_ingest::audio_tags::read_flac_hints(prefix)
            .map_err(|_| Failure::NotTaggedFlac)?;
        let tracks = tracklist(env, release).await?;
        let track = place(release, &tracks, &hints)
            .map_err(|refusal| Failure::Refused(refusal.reason(), json!({})))?;
        let held = json!({
            "release": release, "disc": track.disc, "track": track.track, "state": "held",
        });
        let sink = sink(env, owner).await?;
        let tags = tags(release, track);
        if sink.serving(&tags).await.map_err(unavailable)?.is_some() {
            return Ok(held);
        }
        let sha256 = hex(&Sha256::digest(&body));
        let id = format!("{release}\0{}\0{}\0{sha256}", track.disc, track.track);
        let ticket = format!("mf-{}", &hex(&Sha256::digest(id.as_bytes()))[..32]);
        if sink.status(&ticket).await.map_err(unavailable)?.is_none() {
            let verified = VerifiedFile {
                bytes: body.len() as u64,
                sha256,
            };
            let body = stream::iter([Ok(body)]);
            let ingest = sink.ingest(&ticket, &tags, &verified, body).await;
            ingest.map_err(unavailable)?;
        }
        Ok(held)
    }

    /// Publishes the album once every position is held, then completes waiting requests.
    pub(crate) async fn complete(env: &Env, owner: &str, release: &str) -> Result<Value, Failure> {
        let tracks = tracklist(env, release).await?;
        let sink = sink(env, owner).await?;
        let mut tickets = Vec::with_capacity(tracks.len());
        for track in &tracks {
            tickets.push(
                sink.serving(&tags(release, track))
                    .await
                    .map_err(unavailable)?,
            );
        }
        let gaps = missing(&tracks, &tickets);
        if !gaps.is_empty() {
            let gaps: Vec<_> = gaps
                .iter()
                .map(|(disc, track)| json!({"disc": disc, "track": track}))
                .collect();
            return Err(Failure::Refused("incomplete", json!({ "missing": gaps })));
        }
        let tickets: Vec<String> = tickets.into_iter().flatten().collect();
        sink.release(&tickets).await.map_err(unavailable)?;
        let (app, _) = connect_fulfilment(env).await.map_err(unavailable)?;
        let now = i64::try_from(clock()).map_err(unavailable)?;
        // Every waiting member's request completes, not only the owner's own.
        let store = PgFulfilmentStore::new(app);
        let completed = complete_waiting(&store, release, &tracks, now)
            .await
            .map_err(unavailable)?;
        Ok(json!({"release": release, "tracks": tracks.len(), "completed": completed}))
    }
}
