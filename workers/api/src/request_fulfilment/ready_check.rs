use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::{TargetKind, TRANSIENT};
use crate::catalogue::{Playable, ReleasePosition};

#[cfg(all(test, feature = "postgres-tests"))]
use crate::catalogue_detail::Page;
use crate::logging::{fields_from_json, Level, REDACTED};

const MAX_LISTED: usize = 24;
const MAX_VALUE_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Track {
    pub disc: i16,
    pub number: i16,
    pub mbid: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Gap {
    Unexplained,
    InLibrary,
    Reason(String),
}

impl Gap {
    fn code(&self) -> &str {
        match self {
            Self::Unexplained => "-",
            Self::InLibrary => "in_library",
            Self::Reason(reason) => reason,
        }
    }

    fn explained(&self) -> bool {
        matches!(self, Self::Reason(_))
    }
}

/// The listed tracks that the page of `release` can't play at their own disc and track, or
/// `None` without such a page. A recording can fill several positions, and each needs its
/// own copy.
#[cfg(all(test, feature = "postgres-tests"))]
pub(super) fn off_page<'a>(
    listed: &'a [Track],
    page: Option<&Page>,
    release: &str,
    playable: &Playable,
) -> Option<Vec<&'a Track>> {
    let Some(Page::Album(page)) = page else {
        return None;
    };
    let gaps: HashSet<_> = (page.unplayable(release, playable)?.iter())
        .map(|t| (t.medium_no, t.track_no, t.mbid.as_str()))
        .collect();
    let gone = |t: &&Track| gaps.contains(&(t.disc, t.number, t.mbid.as_str()));
    Some(listed.iter().filter(gone).collect())
}

fn song_plays(
    playable: &Playable,
    recording: &str,
    release: Option<&str>,
    position: Option<(i16, i16)>,
) -> bool {
    match release {
        None => playable.contains(recording),
        Some(release) => playable.copies(recording).iter().any(|copy| {
            copy.release.as_deref() == Some(release)
                && position.is_none_or(|at| copy.position == Some(at))
                && copy.track_id.is_some()
        }),
    }
}

fn loggable(value: &str) -> bool {
    fields_from_json(json!({ "value": value })).is_ok()
}

fn text(head: &str, title: &str) -> String {
    let mut line = format!("{head}{title}");
    let mut end = line.len().min(MAX_VALUE_BYTES);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line.truncate(end);
    match loggable(&line) {
        true => line,
        false => format!("{head}{REDACTED}"),
    }
}

pub(super) struct Short<'a> {
    pub request: &'a str,
    pub kind: &'a str,
    pub mbid: &'a str,
    pub title: &'a str,
    pub total: usize,
    pub missing: Vec<(&'a Track, Gap)>,
}

impl Short<'_> {
    pub(super) fn event(&self) -> (Level, &'static str, Value) {
        let unexplained = self.missing.iter().filter(|(_, g)| !g.explained()).count();
        let mut fields = json!({
            "track_request": text("", self.request),
            "kind": self.kind,
            "target_mbid": self.mbid,
            "release_title": text("", self.title),
            "matched": self.total - self.missing.len(),
            "total": self.total,
            "missing": self.missing.len(),
            "unexplained": unexplained,
        });
        let mut listed: Vec<_> = self.missing.iter().collect();
        listed.sort_by_key(|(_, gap)| gap.explained());
        for (i, (t, gap)) in listed.into_iter().take(MAX_LISTED).enumerate() {
            let head = format!("{}.{} {} {} ", t.disc, t.number, t.mbid, gap.code());
            fields[format!("track_{:02}", i + 1)] = text(&head, &t.title).into();
        }
        match unexplained > 0 || self.total == 0 {
            true => (Level::Error, "api.ready_check.short", fields),
            false => (Level::Warn, "api.ready_check.explained", fields),
        }
    }
}

pub(super) struct Request {
    pub id: String,
    pub kind: String,
    pub mbid: String,
    pub title: String,
    /// The release a supporter chose for a recording, and their place on it.
    pub release: Option<String>,
    pub position: Option<(i16, i16)>,
}

#[derive(Default)]
pub(super) struct Release {
    pub tracks: Vec<Track>,
    pub on_page: bool,
}

pub(super) type Reasons = HashMap<String, Option<String>>;

pub(super) trait Deps {
    async fn releases(&self, mbids: &[&str]) -> Result<HashMap<String, Release>, &'static str>;
    async fn playable(
        &self,
        recordings: &[&str],
        editions: &[&str],
    ) -> Result<Playable, &'static str>;
    async fn reasons(&self, kind: TargetKind, mbids: &[&str]) -> Result<Reasons, &'static str>;
    async fn queue(&self, kind: TargetKind, mbid: &str) -> bool;
    fn emit(&self, level: Level, event: &str, fields: Value);
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Totals {
    pub ready: Option<usize>,
    pub checked: usize,
    pub tracks: usize,
    pub matched: usize,
    pub short: usize,
    pub errors: usize,
    pub skipped: usize,
    pub queued: usize,
}

pub(super) const REQUEST_BATCH: usize = 32;
pub(super) const RECORDING_BATCH: usize = 512;

pub(super) async fn check(
    deps: &impl Deps,
    requests: &[Request],
    hour: u32,
    mut room: u32,
    totals: &mut Totals,
) {
    let (mut releases, mut recordings): (Vec<_>, Vec<_>) =
        requests.iter().partition(|r| r.kind == "release");
    // Reversing the hour bits spreads starts across halves, then quarters, etc.
    // Each aligned block of 2^k hours starts once in each of 2^k equal slices.
    for requests in [&mut releases, &mut recordings] {
        let offset = (u64::from(hour.reverse_bits()) * requests.len() as u64) >> 32;
        requests.rotate_left(offset as usize);
    }
    // Only release requests get follow-ups.
    for (requests, room) in [(&recordings, &mut 0), (&releases, &mut room)] {
        for batch in requests.chunks(REQUEST_BATCH) {
            let mut pending = vec![batch];
            while let Some(batch) = pending.pop() {
                if let Err(stage) = check_batch(deps, batch, room, totals).await {
                    if batch.len() == 1 {
                        skip(deps, batch, stage, totals);
                    } else {
                        // A bad row or a statement timeout must not lose the rest of the batch.
                        // All fallible reads finish before any follow-ups or audit events.
                        let (first, rest) = batch.split_at(batch.len() / 2);
                        pending.extend([rest, first]);
                    }
                }
            }
        }
    }
}

async fn check_batch(
    deps: &impl Deps,
    requests: &[&Request],
    room: &mut u32,
    totals: &mut Totals,
) -> Result<(), &'static str> {
    if requests[0].kind != "release" {
        let recordings: Vec<_> = requests.iter().map(|r| recording(r)).collect();
        let batch: Vec<_> = requests.iter().copied().zip(&recordings).collect();
        return settle(deps, &batch, room, totals).await;
    }

    let mut mbids: Vec<_> = requests.iter().map(|r| r.mbid.as_str()).collect();
    mbids.sort_unstable();
    mbids.dedup();
    let releases = deps.releases(&mbids).await?;
    let empty = Release::default();
    let batch: Vec<_> = requests
        .iter()
        .map(|&r| (r, releases.get(&r.mbid).unwrap_or(&empty)))
        .collect();
    settle(deps, &batch, room, totals).await
}

fn skip(deps: &impl Deps, requests: &[&Request], stage: &str, totals: &mut Totals) {
    totals.skipped += requests.len();
    let mut fields = json!({ "stage": stage, "requests": requests.len() });
    if let [r] = requests {
        fields["track_request"] = text("", &r.id).into();
        fields["target_mbid"] = r.mbid.as_str().into();
    }
    deps.emit(Level::Error, "api.ready_check.skipped", fields);
}

fn recording(r: &Request) -> Release {
    let track = Track {
        disc: 1,
        number: 1,
        mbid: r.mbid.clone(),
        title: r.title.clone(),
    };
    Release {
        tracks: vec![track],
        on_page: false,
    }
}

async fn reasons<'a>(
    deps: &impl Deps,
    kind: TargetKind,
    targets: impl Iterator<Item = &'a str>,
) -> Result<Reasons, &'static str> {
    let mut targets: Vec<_> = targets.collect();
    targets.sort_unstable();
    targets.dedup();
    let mut jobs = Reasons::new();
    for targets in targets.chunks(RECORDING_BATCH) {
        jobs.extend(deps.reasons(kind, targets).await?);
    }
    Ok(jobs)
}

async fn follow_up(
    deps: &impl Deps,
    kind: TargetKind,
    mbid: &str,
    jobs: &mut Reasons,
    room: &mut u32,
    totals: &mut Totals,
) {
    let queueable = match jobs.get(mbid) {
        None => true,
        Some(reason) => reason.as_deref().is_some_and(|r| TRANSIENT.contains(&r)),
    };
    if *room > 0 && queueable && deps.queue(kind, mbid).await {
        jobs.insert(mbid.to_owned(), Some("fetch_pending".to_owned()));
        *room -= 1;
        totals.queued += 1;
    }
}

pub(super) fn edition_gaps<'a>(
    release: &'a Release,
    mbid: &str,
    playable: &Playable,
) -> Vec<&'a Track> {
    release
        .tracks
        .iter()
        .filter(|t| {
            !release.on_page
                || (ReleasePosition {
                    release: mbid,
                    recording: &t.mbid,
                    medium_no: t.disc,
                    track_no: t.number,
                })
                .audio(playable)
                .is_none()
        })
        .collect()
}

async fn settle(
    deps: &impl Deps,
    batch: &[(&Request, &Release)],
    room: &mut u32,
    totals: &mut Totals,
) -> Result<(), &'static str> {
    let keys: HashSet<_> = batch
        .iter()
        .flat_map(|(_, release)| release.tracks.iter().map(|t| t.mbid.as_str()))
        .collect();
    let keys: Vec<_> = keys.into_iter().collect();
    let mut editions: Vec<_> = batch
        .iter()
        .filter_map(|(r, _)| {
            if r.kind == "release" {
                Some(r.mbid.as_str())
            } else {
                r.release.as_deref()
            }
        })
        .filter(|mbid| crate::catalogue::is_catalogue_mbid(mbid))
        .collect();
    editions.sort_unstable();
    editions.dedup();
    let mut playable = Playable::default();
    for keys in keys.chunks(RECORDING_BATCH) {
        playable.add_missing(deps.playable(keys, &editions).await?);
    }

    let mut short = Vec::new();
    for &(r, release) in batch {
        let tracks = &release.tracks;
        let (missing, edition_repair) = if r.kind == "release" {
            let missing = edition_gaps(release, &r.mbid, &playable);
            let repair = release.on_page && missing.iter().any(|t| playable.contains(&t.mbid));
            (missing, repair)
        } else {
            let gone =
                |t: &&Track| !song_plays(&playable, &t.mbid, r.release.as_deref(), r.position);
            (tracks.iter().filter(gone).collect(), false)
        };
        if !missing.is_empty() || tracks.is_empty() {
            short.push((r, tracks.len(), missing, edition_repair));
        }
    }

    let absent = short
        .iter()
        .flat_map(|(_, _, missing, _)| missing)
        .filter(|t| !playable.contains(&t.mbid))
        .map(|t| t.mbid.as_str());
    let repairs = short
        .iter()
        .filter(|(_, _, _, repair)| *repair)
        .map(|(r, _, _, _)| r.mbid.as_str());
    let mut albums = reasons(deps, TargetKind::Release, repairs).await?;
    let mut jobs = reasons(deps, TargetKind::Recording, absent).await?;
    let expected: usize = batch.iter().map(|(_, r)| r.tracks.len()).sum();
    let missing: usize = short.iter().map(|(_, _, missing, _)| missing.len()).sum();
    totals.checked += batch.len();
    totals.tracks += expected;
    totals.matched += expected - missing;
    totals.short += short.len();
    for (r, total, missing, repair) in short {
        if repair {
            follow_up(
                deps,
                TargetKind::Release,
                &r.mbid,
                &mut albums,
                room,
                totals,
            )
            .await;
        }
        let mut attempted = HashSet::new();
        for t in &missing {
            if !playable.contains(&t.mbid) && attempted.insert(t.mbid.as_str()) {
                follow_up(
                    deps,
                    TargetKind::Recording,
                    &t.mbid,
                    &mut jobs,
                    room,
                    totals,
                )
                .await;
            }
        }
        let missing = missing.into_iter().map(|track| {
            let (job, fallback) = if playable.contains(&track.mbid) {
                (albums.get(&r.mbid), Gap::InLibrary)
            } else {
                (jobs.get(&track.mbid), Gap::Unexplained)
            };
            let gap = match job {
                Some(Some(reason)) => Gap::Reason(reason.clone()),
                _ => fallback,
            };
            (track, gap)
        });
        let (level, event, mut fields) = Short {
            request: &r.id,
            kind: &r.kind,
            mbid: &r.mbid,
            title: &r.title,
            total,
            missing: missing.collect(),
        }
        .event();
        if let Some(release) = &r.release {
            fields["release_mbid"] = json!(release);
        }
        totals.errors += usize::from(level == Level::Error);
        deps.emit(level, event, fields);
    }
    Ok(())
}

#[cfg(any(
    all(test, feature = "postgres-tests"),
    all(target_arch = "wasm32", feature = "encrypted-upload-caller")
))]
pub(super) mod mirror_read {
    use super::{HashMap, Release, Track};
    use crate::catalogue::{display_title_join, track_title, track_titles};
    use crate::postgres::{MirrorQuery, PgConnect};
    use std::sync::OnceLock;
    use tokio_postgres::types::Type;

    // The album page always keeps the complete requested edition first, even above
    // its usual track cap. Only that edition can supply gaps for the original MBID.
    // Missing releases (including old IDs), or releases without a group page, have
    // no exact edition on the page. Sibling tracks cannot affect these comparisons.
    const RELEASES_SQL: &str = concat!(
        "SELECT w.mbid AS wanted, r.mbid::text = w.mbid AND EXISTS (SELECT FROM mb_release_group g \
           WHERE g.mbid = r.release_group_mbid) AS on_page, \
           t.recording_mbid::text AS recording_mbid, t.medium_no, t.track_no, ",
        track_title!(),
        " AS title FROM unnest($1::text[]) w(mbid) JOIN mb_release r ON r.mbid = w.mbid::uuid \
         JOIN LATERAL (SELECT t.* FROM mb_track t WHERE t.release_mbid = r.mbid OFFSET 0) t ON true \
         JOIN mb_recording rec ON rec.mbid = t.recording_mbid",
        display_title_join!(),
        " ORDER BY w.mbid, t.medium_no, t.track_no, rec.mbid"
    );

    pub(in crate::request_fulfilment) async fn read(
        mirror: &mut impl PgConnect,
        mbids: &[&str],
    ) -> Result<HashMap<String, Release>, tokio_postgres::Error> {
        static RECORDED: OnceLock<String> = OnceLock::new();
        let tx = mirror.read_only_snapshot().await?;
        // Hyperdrive only keeps a statement limit inside a transaction.
        tx.set_local_statement_timeout(5_000).await?;
        let sql = track_titles(&tx).await.shown(&RECORDED, RELEASES_SQL);
        let rows = tx
            .query_with_overlays(sql, &[(&mbids, Type::TEXT_ARRAY)])
            .await?;
        tx.commit().await?;
        let mut releases: HashMap<String, Release> = HashMap::new();
        for row in rows {
            let release = releases.entry(row.try_get("wanted")?).or_default();
            release.on_page = row.try_get("on_page")?;
            release.tracks.push(Track {
                disc: row.try_get("medium_no")?,
                number: row.try_get("track_no")?,
                mbid: row.try_get("recording_mbid")?,
                title: row.try_get("title")?,
            });
        }
        Ok(releases)
    }
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) use run::{on_the_hour, run};

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
mod run {
    use std::time::Duration;

    use futures_util::future::{select, Either};
    use futures_util::lock::Mutex;
    use serde_json::{json, Value};
    use worker::Env;

    use super::super::fair_share::SourceBudget;
    use super::super::runtime::fulfilment_store;
    use super::super::{PgFulfilmentStore, TargetKind};
    use super::{mirror_read, Deps, HashMap, Reasons, Release, Request, Totals};
    use crate::catalogue::Playable;
    use crate::ingest_session_stage_policy::worker::secret;
    use crate::logging::{Level, LogRecord, Worker};
    use crate::postgres::{PgClient, PgQuery};
    use crate::worker_entry::{connect_fulfilment, connect_fulfilment_app, owner_playable};

    const TIMEOUT_SECS: u64 = 120;
    const RECHECK_TIMEOUT_SECS: u64 = 15;

    // A shared recording may have several ready releases and others still
    // pending. Audit each delivered choice, including partial settlements.
    const READY_SQL: &str = "SELECT r.id, r.target_kind, r.target_mbid, r.title, s.release_mbid,
           (to_jsonb(s)->>'medium_no')::smallint, (to_jsonb(s)->>'track_no')::smallint
         FROM track_requests r JOIN track_request_supporters s ON s.request_id = r.id
         LEFT JOIN track_request_notices n ON n.request_id = r.id AND n.user_id = s.user_id
         WHERE r.status = 'fulfilled' OR (r.status = 'open' AND r.resolved_by IS NULL
           AND (n.user_id IS NOT NULL OR (s.release_mbid IS NULL AND EXISTS (
             SELECT FROM fulfilment_job_requests m JOIN fulfilment_jobs j ON j.request_id = m.job_id
             WHERE m.request_id = r.id AND j.state = 'playable'))))
         GROUP BY r.id, s.release_mbid, 6, 7 ORDER BY count(*) DESC, r.created_at, r.id, s.release_mbid, 6, 7";

    pub(crate) fn on_the_hour(scheduled_millis: f64) -> bool {
        (scheduled_millis / 60_000.0).floor() % 60.0 == 0.0
    }

    fn emit(level: Level, event: &str, trace: &str, fields: Value) {
        let record = crate::logging::fields_from_json(fields).and_then(|fields| {
            let now = worker::Date::now().as_millis();
            LogRecord::new(Worker::Api, level, trace, event, fields, now)
        });
        let Ok(line) = record.map(|record| record.to_json_line()) else {
            worker::console_error!("ready check record refused: {}", event);
            return;
        };
        match level {
            Level::Error => worker::console_error!("{line}"),
            Level::Warn => worker::console_warn!("{line}"),
            _ => worker::console_log!("{line}"),
        }
    }

    pub(crate) async fn run(env: &Env, trace: &str) {
        let mut totals = Totals::default();
        // Give weekly retries their own window before the scan. Both spend the same hourly room.
        let rechecked = within(RECHECK_TIMEOUT_SECS, recheck(env)).await;
        let checked = within(TIMEOUT_SECS, check(env, trace, &mut totals)).await;
        let mut fields = json!({
            "ready": totals.ready,
            "checked": totals.checked,
            "tracks": totals.tracks,
            "matched": totals.matched,
            "short": totals.short,
            "errors": totals.errors,
            "skipped": totals.skipped,
            "follow_ups_queued": totals.queued,
        });
        match rechecked {
            Ok(queued) => fields["weekly_rechecks_queued"] = queued.into(),
            Err(stage) => {
                let mut failed = fields.clone();
                failed["stage"] = format!("recheck_{stage}").into();
                emit(Level::Error, "api.ready_check.failed", trace, failed);
            }
        }
        match checked {
            Ok(()) => emit(Level::Info, "api.ready_check.done", trace, fields),
            Err(stage) => {
                fields["stage"] = stage.into();
                emit(Level::Error, "api.ready_check.failed", trace, fields);
            }
        }
    }

    async fn within<T>(
        secs: u64,
        work: impl std::future::Future<Output = Result<T, &'static str>>,
    ) -> Result<T, &'static str> {
        let limit = worker::Delay::from(Duration::from_secs(secs));
        match select(std::pin::pin!(work), limit).await {
            Either::Left((done, _)) => done,
            Either::Right(_) => Err("timeout"),
        }
    }

    fn unix_now() -> Result<i64, &'static str> {
        i64::try_from(worker::Date::now().as_millis() / 1000).map_err(|_| "clock")
    }

    fn budget(env: &Env) -> Option<SourceBudget> {
        crate::music_source_runtime::source_config_from_env(env).ok()?;
        let var = |name: &str| env.var(name).ok().map(|value| value.to_string());
        Some(SourceBudget::from_vars(var))
    }

    fn store(env: &Env, app: PgClient) -> PgFulfilmentStore<PgClient> {
        let owner = secret(env, "REQUEST_FULFILMENT_OWNER_ID").unwrap_or_default();
        fulfilment_store(env, app, &owner)
    }

    async fn recheck(env: &Env) -> Result<u32, &'static str> {
        let Some(budget) = budget(env) else {
            return Ok(0);
        };
        let app = connect_fulfilment_app(env).await.map_err(|_| "database")?;
        let queued = store(env, app)
            .recheck_follow_ups(budget, unix_now()?)
            .await;
        queued.map_err(|_| "jobs")
    }

    struct Live<'a> {
        env: &'a Env,
        trace: &'a str,
        now: i64,
        app: PgClient,
        mirror: Mutex<PgClient>,
        store: PgFulfilmentStore<PgClient>,
    }

    impl Deps for Live<'_> {
        async fn releases(&self, mbids: &[&str]) -> Result<HashMap<String, Release>, &'static str> {
            let mut mirror = self.mirror.lock().await;
            mirror_read::read(&mut *mirror, mbids)
                .await
                .map_err(|_| "mirror")
        }

        async fn playable(
            &self,
            recordings: &[&str],
            editions: &[&str],
        ) -> Result<Playable, &'static str> {
            owner_playable(self.env, &self.app, recordings, editions)
                .await
                .map_err(|_| "playable")
        }

        async fn reasons(&self, kind: TargetKind, mbids: &[&str]) -> Result<Reasons, &'static str> {
            self.store
                .follow_up_reasons(kind, mbids)
                .await
                .map_err(|_| "jobs")
        }

        async fn queue(&self, kind: TargetKind, mbid: &str) -> bool {
            let queued = self.store.queue_follow_up(kind, mbid, self.now).await;
            queued.unwrap_or(false)
        }

        fn emit(&self, level: Level, event: &str, fields: Value) {
            emit(level, event, self.trace, fields);
        }
    }

    async fn check(env: &Env, trace: &str, totals: &mut Totals) -> Result<(), &'static str> {
        let ((app, mirror), jobs) =
            futures_util::future::try_join(connect_fulfilment(env), connect_fulfilment_app(env))
                .await
                .map_err(|_| "database")?;
        let store = store(env, jobs);
        let rows = app.query_typed(READY_SQL, &[]).await;
        let requests: Vec<Request> = rows
            .map_err(|_| "requests")?
            .iter()
            .map(|row| Request {
                id: row.get(0),
                kind: row.get(1),
                mbid: row.get(2),
                title: row.get(3),
                release: row.get(4),
                position: row.get::<_, Option<i16>>(5).zip(row.get(6)),
            })
            .collect();
        totals.ready = Some(requests.len());
        let now = unix_now()?;
        let hour = u32::try_from(now / 3600).map_err(|_| "clock")?;
        let room = match budget(env) {
            Some(budget) => store.follow_up_room(budget, now).await,
            None => Ok(0),
        };
        let live = Live {
            env,
            trace,
            now,
            app,
            mirror: Mutex::new(mirror),
            store,
        };
        super::check(&live, &requests, hour, room.map_err(|_| "jobs")?, totals).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(number: i16, mbid: &str, title: &str) -> Track {
        Track {
            disc: 1,
            number,
            mbid: mbid.into(),
            title: title.into(),
        }
    }

    #[test]
    fn a_ready_song_must_play_on_its_selected_release() {
        let copy = crate::catalogue::Audio {
            release: Some("hours".into()),
            track_id: Some("creek-1".into()),
            position: Some((1, 1)),
        };
        let playable = [("creek".to_owned(), copy)].into_iter().collect();
        let plays = |release, at| song_plays(&playable, "creek", release, at);
        assert!(plays(None, None));
        assert!(plays(Some("hours"), Some((1, 1))));
        assert!(!plays(Some("hours"), Some((1, 2))));
        assert!(!plays(Some("boats"), None));
    }

    #[test]
    fn a_shortfall_is_an_error_until_every_gap_has_a_reason_and_always_logs() {
        let tracks = [
            track(1, "a", "Token of love"),
            track(2, "b", "é".repeat(300).as_str()),
            track(3, "c", "Absent"),
        ];
        let mut short = Short {
            request: "request-1",
            kind: "release",
            mbid: "release-1",
            title: "Album",
            total: 3,
            missing: vec![
                (&tracks[0], Gap::Reason("no_source_candidates".into())),
                (&tracks[1], Gap::InLibrary),
                (&tracks[2], Gap::Unexplained),
            ],
        };
        let (level, event, fields) = short.event();
        assert_eq!((level, event), (Level::Error, "api.ready_check.short"));
        assert!(fields["track_01"]
            .as_str()
            .unwrap()
            .starts_with("1.2 b in_library é"));
        assert_eq!(fields["track_02"], "1.3 c - Absent");
        assert_eq!(fields["track_03"], "1.1 a no_source_candidates [REDACTED]");
        fields_from_json(fields).unwrap();

        short.missing.truncate(1);
        let (level, event, _) = short.event();
        assert_eq!((level, event), (Level::Warn, "api.ready_check.explained"));
    }
}
