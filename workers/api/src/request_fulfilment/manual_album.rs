//! The browser nominates positions by decoded samples. The Worker verifies each
//! upload against the independent original for the chosen position, regardless
//! of tags. Each upload is staged, taking no position, until every position
//! has passed and the album is published whole.

use super::import::Decoded;
use super::placement::{At, Conflict, Delivered, Doubt, Placement, Proof};
use super::transitions::transition;
use super::{Entry, FulfilmentStore, State, StoreError, Target};

/// What an owner's file shows about itself: its exact samples and their
/// length. Its tags are the owner's to correct on the page, so none reach
/// placement and none can hold it.
pub(crate) fn delivered(audio: Decoded) -> Delivered {
    let length_ms = audio.samples.saturating_mul(1000) / u64::from(audio.sample_rate.max(1));
    Delivered {
        audio: Some(audio),
        tags: Vec::new(),
        length_ms: u32::try_from(length_ms).ok(),
        sounds_like: None,
    }
}

/// The proof that a file's samples are the reference at its position, or what
/// the owner is told instead, with the other position whose reference they are.
pub(crate) fn proven(placement: Placement) -> Result<Proof, (&'static str, Option<At>)> {
    Err(match placement {
        Placement::Place(proof) => return Ok(proof),
        Placement::Review(Doubt::NothingApproved) => ("no_reference", None),
        Placement::Review(Doubt::NotTheApprovedAudio) => ("not_the_reference", None),
        // An owner's file carries no tags here, so no claim can hold it.
        Placement::Review(Doubt::Unverified | Doubt::SoundsLike(_) | Doubt::Unreadable(_))
        | Placement::Block(Conflict::Claim(_)) => ("unverified_audio", None),
        Placement::Block(Conflict::AudioOf(at)) => ("audio_of_another_position", Some(at)),
        Placement::Block(Conflict::Title(_)) => ("title_mismatch", None),
        Placement::Block(Conflict::Length) => ("length_mismatch", None),
        Placement::Block(Conflict::NotListed) => ("not_on_release", None),
    })
}

/// What one listed position holds when the owner completes the album.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Held {
    /// A file whose stored samples are the position's reference: playing
    /// there already, or staged for it.
    Proven(Entry),
    /// A file that is not, or no longer, the reference.
    Unproven,
    /// Nothing.
    Empty,
}

/// What to release, or every position that keeps the album unpublished.
pub(crate) fn completion(held: &[(At, Held)]) -> Result<Vec<Entry>, (Vec<At>, Vec<At>)> {
    let (mut tickets, mut missing, mut unproven) = (Vec::new(), Vec::new(), Vec::new());
    for (at, held) in held {
        match held {
            Held::Proven(entry) => tickets.push(entry.clone()),
            Held::Unproven => unproven.push(*at),
            Held::Empty => missing.push(*at),
        }
    }
    match held.is_empty() || !missing.is_empty() || !unproven.is_empty() {
        true => Err((missing, unproven)),
        false => Ok(tickets),
    }
}

/// Moves every unfinished job for these targets to playable, whatever it was
/// doing: every position now plays its reference. A save a tick races is read
/// again, so none is missed. Returns the jobs it moved.
pub(crate) async fn complete_waiting<S: FulfilmentStore>(
    store: &S,
    targets: &[Target],
    now: i64,
) -> Result<Vec<String>, StoreError> {
    let mut completed = Vec::new();
    for mut job in store.unfinished_for(targets).await? {
        for _ in 0..3 {
            let done = transition(job.clone(), State::Playable, now, now);
            if store.save(&done, job.version).await? {
                completed.push(done.request_id);
                break;
            }
            match store.get(&job.request_id).await? {
                Some(current) if current.state != State::Playable => job = current,
                _ => break,
            }
        }
    }
    Ok(completed)
}

/// An album's requests, by id and title, as listeners read them once it is complete.
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Settled {
    /// Open when completion began and fulfilled now.
    pub(crate) fulfilled: Vec<(String, String)>,
    /// Still open, in the order they were made. Reopened deliveries are among
    /// them, so a page that doesn't read `reopened` still lists them.
    pub(crate) open: Vec<(String, String)>,
    /// Those of `open` reopened by hand, which only an admin resolves. The rest
    /// wait for the cron's rule.
    pub(crate) reopened: Vec<(String, String)>,
}

/// Completes the album's jobs, then fulfils each request the cron's rule
/// serves, with a job or before its first one, once, and reads back what
/// listeners now see.
#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
pub(crate) async fn settle<C: crate::postgres::PgConnect>(
    store: &super::PgFulfilmentStore<C>,
    targets: &[Target],
    now: i64,
) -> Result<Settled, StoreError> {
    let waiting = store.requests_for(targets, &[]).await?;
    let waiting: Vec<String> = waiting.into_iter().map(|(id, ..)| id).collect();
    complete_waiting(store, targets, now).await?;
    store.fulfil_served(targets, now).await?;
    let mut settled = Settled::default();
    for (id, title, status) in store.requests_for(targets, &waiting).await? {
        match status.as_str() {
            "open" => settled.open.push((id, title)),
            "reopened" => {
                settled.reopened.push((id.clone(), title.clone()));
                settled.open.push((id, title));
            }
            "fulfilled" => settled.fulfilled.push((id, title)),
            _ => {}
        }
    }
    Ok(settled)
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) mod worker {
    use futures_util::stream;
    use nntune_music_source::MbTracklist;
    use serde::{Deserialize, Serialize};
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use worker::Env;

    use super::{completion, delivered, proven, settle, Held};
    use crate::postgres::{PgClient, PgQuery};
    use crate::request_fulfilment::{
        import::Decoded,
        import_store::ReleaseImport,
        mirror::PgMirror,
        placement::{place, At, Reference},
        pull::hex,
        reference::NOT_READY,
        runtime::{fulfilment_store, START_IMPORTS},
        runtime_ingest::{clock, ProgrammaticSink, Tags},
        settle::album_targets,
        stored_import::{self, decoded, Imported},
        worker::slots,
        Entry, FileProgress, FileStatus, FulfilmentJob, FulfilmentStore, HandoffError, Mirror,
        Released, Releasing, SinkFile, Staged, State, StoreError, Target, TargetKind, VerifiedFile,
    };
    use crate::worker_entry::{connect_fulfilment, connect_fulfilment_app};
    use tokio_postgres::types::Type;

    /// A file's decoded samples as the owner's browser hashed them, in the
    /// layout of a verified import's `decoded_sha256`. It only nominates
    /// positions; it proves nothing.
    #[derive(Debug, Deserialize, Serialize)]
    #[serde(deny_unknown_fields)]
    struct Audio {
        sha256: String,
        sample_rate: u32,
        bits: u8,
        channels: u8,
        samples: u64,
    }

    /// The owner's files to identify, and the releases their tags or a request
    /// name, whose listings come back even when no file matches them.
    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Lookup {
        files: Vec<Audio>,
        #[serde(default)]
        releases: Vec<String>,
    }

    const LOOKUP_FILES: usize = 200;
    const LOOKUP_RELEASES: usize = 8;
    /// What a file's tags may also claim and the page compares: each listed
    /// release's barcode and the ISRCs of every recording on one.
    const BARCODES_SQL: &str = "SELECT release_mbid::text, barcode FROM public.mb_release_barcode \
         WHERE release_mbid = ANY($1::text[]::uuid[])";
    const ISRCS_SQL: &str =
        "SELECT DISTINCT t.recording_mbid::text, i.isrc FROM public.mb_track t \
         JOIN public.mb_recording_isrc i ON i.recording_mbid = t.recording_mbid \
         WHERE t.release_mbid = ANY($1::text[]::uuid[])";

    /// A lookup within the bounds FLAC and the listings allow, or `None`. It
    /// may name releases with no file the browser could decode, to list them.
    fn lookup(body: &[u8]) -> Option<Lookup> {
        let lookup: Lookup = serde_json::from_slice(body).ok()?;
        let audio = |f: &Audio| {
            f.sha256.len() == 64
                && f.sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                && (1..=1_048_575).contains(&f.sample_rate)
                && (4..=32).contains(&f.bits)
                && (1..=8).contains(&f.channels)
                && (1..1 << 36).contains(&f.samples)
        };
        let release = |r: &String| {
            crate::meter_sink::is_uuid_shaped(r) && !r.bytes().any(|b| b.is_ascii_uppercase())
        };
        let valid = lookup.files.len() <= LOOKUP_FILES
            && !(lookup.files.is_empty() && lookup.releases.is_empty())
            && lookup.files.iter().all(audio)
            && lookup.releases.len() <= LOOKUP_RELEASES
            && lookup.releases.iter().all(release);
        valid.then_some(lookup)
    }

    pub(crate) const PREFIX: &str = "/v1/admin/albums/";
    /// One collected track must fit in the Worker's memory next to its sealed parts.
    pub(crate) const TRACK_BODY_CAP: usize = 64 * 1024 * 1024;

    pub(crate) enum Route<'a> {
        Identify,
        Track(&'a str, At),
        Complete(&'a str),
    }

    pub(crate) fn route<'a>(method: &str, path: &'a str) -> Option<Route<'a>> {
        let rest = path.strip_prefix(PREFIX)?;
        if (method, rest) == ("POST", "identify") {
            return Some(Route::Identify);
        }
        let (release, action) = rest.split_once('/')?;
        if !crate::meter_sink::is_uuid_shaped(release)
            || release.bytes().any(|b| b.is_ascii_uppercase())
        {
            return None;
        }
        let number = |n: &str| {
            let n: u32 = (!n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
                .then(|| n.parse().ok())??;
            (1..=999).contains(&n).then_some(n)
        };
        let parts: Vec<&str> = action.split('/').collect();
        match (method, &parts[..]) {
            ("PUT", ["tracks", disc, track]) => {
                Some(Route::Track(release, (number(disc)?, number(track)?)))
            }
            ("POST", ["complete"]) => Some(Route::Complete(release)),
            _ => None,
        }
    }

    pub(crate) fn owner(env: &Env) -> Option<String> {
        crate::ingest_session_stage_policy::worker::secret(env, "REQUEST_FULFILMENT_OWNER_ID")
            .map(|owner| owner.to_string())
    }

    pub(crate) enum Failure {
        Invalid,
        Refused(&'static str, Value),
        Unavailable,
    }

    fn unavailable<E>(_: E) -> Failure {
        Failure::Unavailable
    }

    fn refused(reason: &'static str) -> Failure {
        Failure::Refused(reason, json!({}))
    }

    fn at_json((disc, track): At) -> Value {
        json!({"disc": disc, "track": track})
    }

    /// A retryable handoff failure is the service's; any other is the file's.
    /// Unreadable tags keep the invalid-FLAC reason earlier pages know, with
    /// `tags` saying the audio was never the reason.
    fn handoff(e: HandoffError) -> Failure {
        match (e.retryable, e.code) {
            (true, _) => Failure::Unavailable,
            (false, stored_import::UNREADABLE_TAGS) => {
                Failure::Refused("fulfilment_invalid_flac", json!({"tags": "unreadable"}))
            }
            (false, code) => refused(code),
        }
    }

    struct Album<'a> {
        release: &'a str,
        /// The API login, which completes requests and may unlink new imports.
        app: PgClient,
        mirror: PgMirror<PgClient>,
        listing: MbTracklist,
        sink: ProgrammaticSink<'a>,
    }

    impl<'a> Album<'a> {
        async fn open(env: &'a Env, owner: &str, release: &'a str) -> Result<Self, Failure> {
            let (app, mirror) = connect_fulfilment(env).await.map_err(unavailable)?;
            let mirror = PgMirror::new(mirror);
            let target = Target {
                kind: TargetKind::Release,
                mbid: release.to_owned(),
            };
            let listing = (mirror.tracklist(&target).await.map_err(unavailable)?)
                .ok_or(refused("unknown_release"))?;
            let sink = ProgrammaticSink::connect(env, owner)
                .await
                .map_err(unavailable)?;
            // Until the writer holds what new imports need, nothing is touched.
            if !sink.ready().await.map_err(unavailable)? {
                return Err(refused(NOT_READY));
            }
            Ok(Self {
                release,
                app,
                mirror,
                listing,
                sink,
            })
        }

        /// The tags the catalogue gives this position, the same as the source's file gets.
        async fn tags(&self, (disc, track): At) -> Result<Tags, Failure> {
            let listed = (self.listing.tracks.iter())
                .find(|t| (t.medium_no, t.track_no) == (disc, track))
                .ok_or(refused("not_on_release"))?;
            let file = FileProgress {
                file_id: String::new(),
                isrc: None,
                disc_number: Some(disc),
                track_number: Some(track),
                bytes: None,
                sha256: None,
                recording_mbid: Some(listed.recording_mbid.clone()),
                ticket: None,
                status: FileStatus::Pending,
                checked: false,
                proof: None,
                staged: None,
            };
            let file = SinkFile {
                request_id: "",
                file: &file,
                release_mbid: Some(self.release),
            };
            self.mirror.fulfilment_tags(file).await.map_err(handoff)
        }

        /// Every import recorded at this release that still keeps its staged
        /// audio, newest first, with that audio.
        async fn staged(&self) -> Result<Vec<(ReleaseImport, Decoded)>, Failure> {
            let recorded = self.sink.uploaded(&self.app, self.release).await;
            let mut staged = Vec::new();
            for import in recorded.map_err(handoff)? {
                if let Some(audio) = self.sink.staged(&import.import).await.map_err(handoff)? {
                    staged.push((import, audio));
                }
            }
            Ok(staged)
        }
    }

    /// Return candidate positions and edition listings, including the barcode and
    /// ISRCs used to check tags. The upload must still prove each audio match.
    pub(crate) async fn identify(env: &Env, owner: &str, body: &[u8]) -> Result<Value, Failure> {
        let lookup = lookup(body).ok_or(Failure::Invalid)?;
        let paused = env.var(START_IMPORTS).ok().map(|v| v.to_string());
        if paused.as_deref() != Some("1") {
            return Err(refused("imports_paused"));
        }
        let (app, mirror) = connect_fulfilment(env).await.map_err(unavailable)?;
        let sink = ProgrammaticSink::connect(env, owner)
            .await
            .map_err(unavailable)?;
        if !sink.ready().await.map_err(unavailable)? {
            return Err(refused(NOT_READY));
        }
        let audio = serde_json::to_string(&lookup.files).map_err(unavailable)?;
        let nominated = sink.nominated(&app, &audio).await.map_err(handoff)?;
        let mut files = vec![Vec::new(); lookup.files.len()];
        let mut matched: Vec<(String, usize)> = Vec::new();
        for (_, release, _) in &nominated {
            match matched.iter_mut().find(|(r, _)| r == release) {
                Some((_, count)) => *count += 1,
                None => matched.push((release.clone(), 1)),
            }
        }
        // The named releases, then those most files are on.
        matched.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut releases = lookup.releases;
        for (release, _) in matched {
            if !releases.contains(&release) {
                releases.push(release);
            }
        }
        releases.truncate(2 * LOOKUP_RELEASES);
        let pairs = |rows: Result<Vec<tokio_postgres::Row>, _>| {
            (rows.map_err(unavailable)?.iter())
                .map(|row| Ok((row.try_get(0)?, row.try_get(1)?)))
                .collect::<Result<Vec<(String, String)>, tokio_postgres::Error>>()
                .map_err(unavailable)
        };
        let barcodes = (mirror.query_typed(BARCODES_SQL, &[(&releases, Type::TEXT_ARRAY)])).await;
        let isrcs = (mirror.query_typed(ISRCS_SQL, &[(&releases, Type::TEXT_ARRAY)])).await;
        let (barcodes, isrcs) = (pairs(barcodes)?, pairs(isrcs)?);
        let mut listed = Vec::with_capacity(releases.len());
        for release in &releases {
            let found = crate::track_requests::release_on(&mirror, release).await;
            let Some((hit, tracks)) = found.map_err(unavailable)? else {
                continue;
            };
            let originals = sink.approved(release).await.map_err(handoff)?;
            for (file, candidate, at) in &nominated {
                if candidate != release {
                    continue;
                }
                let sent = lookup.files.get(*file).ok_or(Failure::Unavailable)?;
                let here = tracks.iter().find(|t| {
                    (u32::try_from(t.medium_no), u32::try_from(t.track_no)) == (Ok(at.0), Ok(at.1))
                });
                let audio =
                    here.and_then(|t| Reference::audio_at(&originals, *at, &t.recording_mbid));
                if audio.is_some_and(|a| {
                    hex(&a.sha256) == sent.sha256
                        && a.sample_rate == sent.sample_rate
                        && a.bits_per_sample == sent.bits
                        && a.channels == sent.channels
                        && a.samples == sent.samples
                }) {
                    let positions = files.get_mut(*file).ok_or(Failure::Unavailable)?;
                    positions.push(json!({"release": release, "disc": at.0, "track": at.1}));
                }
            }
            let tracks = tracks.iter().map(|t| {
                let at = (u32::try_from(t.medium_no), u32::try_from(t.track_no));
                let original =
                    matches!(at, (Ok(d), Ok(n)) if Reference::audio_at(&originals, (d, n), &t.recording_mbid).is_some());
                let isrcs = (isrcs.iter()).filter(|(r, _)| *r == t.recording_mbid);
                json!({
                    "disc": t.medium_no, "track": t.track_no, "title": t.title,
                    "recording": t.recording_mbid,
                    "length_ms": t.duration_ms, "original": original,
                    "isrcs": isrcs.map(|(_, isrc)| isrc).collect::<Vec<_>>(),
                })
            });
            let barcode = (barcodes.iter())
                .find(|(r, _)| *r == hit.mbid)
                .map(|(_, b)| b);
            listed.push(json!({
                "release": hit.mbid, "title": hit.title, "artist": hit.artist_name,
                "year": hit.year, "barcode": barcode, "tracks": tracks.collect::<Vec<_>>(),
            }));
        }
        Ok(json!({"files": files, "releases": listed}))
    }

    /// Stores one file of the album for the position the owner confirmed,
    /// staged until the album is published, when its exact samples are the
    /// reference there. Sending it again changes nothing.
    pub(crate) async fn upload_track(
        env: &Env,
        owner: &str,
        release: &str,
        at: At,
        body: Vec<u8>,
    ) -> Result<Value, Failure> {
        let paused = env.var(START_IMPORTS).ok().map(|v| v.to_string());
        if paused.as_deref() != Some("1") {
            return Err(refused("imports_paused"));
        }
        let album = Album::open(env, owner, release).await?;
        let received = VerifiedFile {
            bytes: body.len() as u64,
            sha256: hex(&Sha256::digest(&body)),
        };
        let chunks = || stream::iter([Ok(body.clone())]);
        let import = (stored_import::import(chunks(), &received).await).map_err(handoff)?;
        let audio = decoded(&import.audio);
        let approved = album.sink.approved(release).await.map_err(handoff)?;
        let placement = place(
            release,
            &slots(&album.listing, &approved),
            &[],
            at,
            &delivered(audio),
        );
        let proof = proven(placement).map_err(|(reason, other)| {
            let other = other.map(at_json).unwrap_or(Value::Null);
            Failure::Refused(reason, json!({"position": at_json(at), "other": other}))
        })?;
        let held = json!({"release": release, "disc": at.0, "track": at.1, "state": "held"});
        let tags = album.tags(at).await?;
        // A position already playing this exact audio takes it again unchanged.
        // Any other audio or recording there stays, held or not, and nothing
        // is unlinked, so nothing is staged for it either.
        let taken = || Failure::Refused("position_taken", json!({"position": at_json(at)}));
        if let Some(ticket) = album.sink.serving(&tags).await.map_err(handoff)? {
            if album.sink.audio(&ticket).await.map_err(handoff)? == Some(audio) {
                return Ok(held);
            }
            return Err(taken());
        }
        if album.sink.taken(&tags).await.map_err(handoff)? {
            return Err(taken());
        }
        let id = format!("{release}\0{}\0{}\0{}", at.0, at.1, hex(&audio.sha256));
        let ticket = format!("mf-{}", &hex(&Sha256::digest(id.as_bytes()))[..32]);
        if (album.staged().await?.iter()).any(|(i, a)| i.ticket == ticket && *a == audio) {
            return Ok(held);
        }
        let stored = stored_import::stored_digest(chunks(), &import.storage).await;
        let imported = Imported {
            received,
            import,
            stored: stored.map_err(handoff)?,
            proof: Some(proof),
        };
        let ingest = album
            .sink
            .ingest(&ticket, &tags, &imported, async || Ok(chunks()));
        ingest.await.map_err(handoff)?;
        Ok(held)
    }

    /// Records the release about to become visible on every unfinished job for
    /// these targets, due now, so a settlement lost after its commit still
    /// finishes ([`Releasing`]). Fails unless each job carries it or is playable.
    async fn intend<S: FulfilmentStore>(
        store: &S,
        targets: &[Target],
        releasing: &Releasing,
        now: i64,
    ) -> Result<(), StoreError> {
        for mut job in store.unfinished_for(targets).await? {
            let mut carried = false;
            for _ in 0..3 {
                let marked = FulfilmentJob {
                    due_at: job.due_at.min(now),
                    releasing: Some(releasing.clone()),
                    ..job.clone()
                };
                if store.save(&marked, job.version).await? {
                    carried = true;
                    break;
                }
                match store.get(&job.request_id).await? {
                    Some(current) if current.state != State::Playable => job = current,
                    _ => {
                        carried = true;
                        break;
                    }
                }
            }
            if !carried {
                return Err(StoreError);
            }
        }
        Ok(())
    }

    /// Releases the album once every position plays or has staged its
    /// reference, then completes each request waiting for it, once.
    pub(crate) async fn complete(env: &Env, owner: &str, release: &str) -> Result<Value, Failure> {
        let album = Album::open(env, owner, release).await?;
        let approved = album.sink.approved(release).await.map_err(handoff)?;
        let staged = album.staged().await?;
        let mut held = Vec::with_capacity(album.listing.tracks.len());
        for listed in &album.listing.tracks {
            let at = (listed.medium_no, listed.track_no);
            let reference = Reference::audio_at(&approved, at, &listed.recording_mbid);
            let tags = album.tags(at).await?;
            let state = match album.sink.serving(&tags).await.map_err(handoff)? {
                Some(ticket) => match album.sink.audio(&ticket).await.map_err(handoff)? {
                    Some(stored) if Some(stored) == reference => Held::Proven(Entry {
                        ticket,
                        at,
                        staged: None,
                    }),
                    _ => Held::Unproven,
                },
                // The newest staged import of its reference, from any delivery.
                None => {
                    let here: Vec<_> = staged.iter().filter(|(i, _)| i.at == at).collect();
                    match here.iter().find(|(_, audio)| Some(*audio) == reference) {
                        Some((import, _)) => Held::Proven(Entry {
                            ticket: import.ticket.clone(),
                            at,
                            staged: Some(Staged {
                                import: import.import.clone(),
                                covers: import.covers.clone(),
                            }),
                        }),
                        None if !here.is_empty() => Held::Unproven,
                        None => Held::Empty,
                    }
                }
            };
            held.push((at, state));
        }
        let entries = completion(&held).map_err(|(missing, unproven)| {
            let list = |ats: Vec<At>| ats.into_iter().map(at_json).collect::<Vec<_>>();
            let gaps = json!({"missing": list(missing), "unproven": list(unproven)});
            Failure::Refused("incomplete", gaps)
        })?;
        let now = i64::try_from(clock()).map_err(unavailable)?;
        // The cron's own rule decides whose requests complete and who hears.
        let store = fulfilment_store(env, album.app, owner);
        let targets = album_targets(release, &album.listing);
        // Each waiting job records the release before any of it can show.
        let shown = album.sink.released(release, &entries).await;
        if shown.map_err(handoff)? == Released::Held {
            let releasing = Releasing {
                release: release.to_owned(),
                tickets: entries.iter().map(|e| e.ticket.clone()).collect(),
            };
            let recorded = intend(&store, &targets, &releasing, now).await;
            recorded.map_err(unavailable)?;
        }
        album
            .sink
            .release(release, &entries)
            .await
            .map_err(handoff)?;
        // Every position now plays, so nothing still staged here will publish.
        // An import just promoted has no staged reference left to remove.
        let mut dropped: Vec<String> = staged.iter().map(|(i, _)| i.ticket.clone()).collect();
        dropped.sort_unstable();
        dropped.dedup();
        if !dropped.is_empty() {
            if let Ok(app) = connect_fulfilment_app(env).await {
                let _ = album.sink.unstage(&app, &dropped).await;
            }
        }
        let settled = settle(&store, &targets, now).await.map_err(unavailable)?;
        let list = |requests: Vec<(String, String)>| {
            let list = requests
                .into_iter()
                .map(|(id, title)| json!({"id": id, "title": title}));
            list.collect::<Vec<_>>()
        };
        Ok(json!({
            "release": release, "tracks": entries.len(),
            "fulfilled": list(settled.fulfilled), "open": list(settled.open),
            "reopened": list(settled.reopened),
        }))
    }
}
