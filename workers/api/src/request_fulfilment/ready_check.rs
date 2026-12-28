use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::TRANSIENT;
use crate::catalogue::Playable;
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

fn title_key(title: &str) -> String {
    title.trim().to_lowercase()
}

pub(super) fn off_page<'a>(expected: &'a [Track], page: &Value) -> Vec<&'a Track> {
    let shown = page["tracks"].as_array().into_iter().flatten();
    let shown: Vec<(&str, String)> = shown
        .filter(|track| track["available"] == true)
        .filter_map(|track| Some((track["mbid"].as_str()?, title_key(track["title"].as_str()?))))
        .collect();
    expected
        .iter()
        .filter(|track| {
            let title = title_key(&track.title);
            !shown.iter().any(|(m, t)| *m == track.mbid || *t == title)
        })
        .collect()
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
}

pub(super) struct Release {
    pub tracks: Vec<Track>,
    pub page: Option<Page>,
}

pub(super) type Reasons = HashMap<String, Option<String>>;

pub(super) trait Deps {
    async fn release(&self, mbid: &str) -> Result<Release, &'static str>;
    async fn playable(&self, recordings: &[&str]) -> Result<Playable, &'static str>;
    async fn reasons(&self, recordings: &[&str]) -> Result<Reasons, &'static str>;
    async fn queue(&self, recording: &str) -> bool;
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

pub(super) async fn check(
    deps: &impl Deps,
    requests: &[Request],
    hour: u32,
    mut room: u32,
    totals: &mut Totals,
) {
    let (mut releases, recordings): (Vec<_>, Vec<_>) =
        requests.iter().partition(|r| r.kind == "release");
    if !recordings.is_empty() {
        let batch: Vec<_> = recordings.iter().map(|r| (*r, recording(r))).collect();
        if let Err(stage) = settle(deps, &batch, &mut room, totals).await {
            skip(deps, &recordings, stage, totals);
        }
    }
    // Reversing the hour bits spreads starts across halves, then quarters, etc.
    // Each aligned block of 2^k hours starts once in each of 2^k equal slices.
    let offset = (u64::from(hour.reverse_bits()) * releases.len() as u64) >> 32;
    releases.rotate_left(offset as usize);
    for r in releases {
        let settled = match deps.release(&r.mbid).await {
            Ok(release) => settle(deps, &[(r, release)], &mut room, totals).await,
            Err(stage) => Err(stage),
        };
        if let Err(stage) = settled {
            skip(deps, &[r], stage, totals);
        }
    }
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
        page: None,
    }
}

async fn settle(
    deps: &impl Deps,
    batch: &[(&Request, Release)],
    room: &mut u32,
    totals: &mut Totals,
) -> Result<(), &'static str> {
    let mut recordings: HashSet<&str> = HashSet::new();
    for (_, release) in batch {
        recordings.extend(release.tracks.iter().map(|t| t.mbid.as_str()));
        recordings.extend(release.page.iter().flat_map(|page| page.recordings()));
    }
    let recordings: Vec<&str> = recordings.into_iter().collect();
    let playable = deps.playable(&recordings).await?;

    let mut short = Vec::new();
    for (r, Release { tracks, page }) in batch {
        let missing: Vec<&Track> = if r.kind == "release" {
            let page = page.clone().map_or(Value::Null, |page| {
                let (untitled, none) = (HashMap::new(), Default::default());
                page.render(&playable, &untitled, false, &none, &Default::default())
            });
            off_page(tracks, &page)
        } else {
            let gone = |t: &&Track| !playable.contains(&t.mbid);
            tracks.iter().filter(gone).collect()
        };
        if !missing.is_empty() || tracks.is_empty() {
            short.push((r, tracks.len(), missing));
        }
    }

    let absent: Vec<&str> = short
        .iter()
        .flat_map(|(_, _, missing)| missing)
        .filter(|t| !playable.contains(&t.mbid))
        .map(|t| t.mbid.as_str())
        .collect();
    let mut jobs = match absent.is_empty() {
        true => Reasons::new(),
        false => deps.reasons(&absent).await?,
    };
    let expected: usize = batch.iter().map(|(_, r)| r.tracks.len()).sum();
    let missing: usize = short.iter().map(|(_, _, missing)| missing.len()).sum();
    totals.checked += batch.len();
    totals.tracks += expected;
    totals.matched += expected - missing;
    totals.short += short.len();
    for (r, total, missing) in short {
        for track in missing.iter().filter(|_| r.kind == "release") {
            let queueable = match jobs.get(&track.mbid) {
                None => true,
                Some(reason) => reason.as_deref().is_some_and(|r| TRANSIENT.contains(&r)),
            };
            if *room == 0 || playable.contains(&track.mbid) || !queueable {
                continue;
            }
            if deps.queue(&track.mbid).await {
                jobs.insert(track.mbid.clone(), Some("fetch_pending".to_owned()));
                *room -= 1;
                totals.queued += 1;
            }
        }
        let missing = missing.into_iter().map(|track| {
            let gap = if playable.contains(&track.mbid) {
                Gap::InLibrary
            } else {
                match jobs.get(&track.mbid) {
                    Some(Some(reason)) => Gap::Reason(reason.clone()),
                    _ => Gap::Unexplained,
                }
            };
            (track, gap)
        });
        let (level, event, fields) = Short {
            request: &r.id,
            kind: &r.kind,
            mbid: &r.mbid,
            title: &r.title,
            total,
            missing: missing.collect(),
        }
        .event();
        totals.errors += usize::from(level == Level::Error);
        deps.emit(level, event, fields);
    }
    Ok(())
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) use run::{on_the_hour, run};

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
mod run {
    use std::time::Duration;

    use futures_util::future::{select, try_join3, Either};
    use futures_util::lock::Mutex;
    use serde_json::{json, Value};
    use tokio_postgres::types::Type;
    use worker::Env;

    use super::super::fair_share::SourceBudget;
    use super::super::runtime::fulfilment_store;
    use super::super::PgFulfilmentStore;
    use super::{Deps, Reasons, Release, Request, Totals, Track};
    use crate::catalogue::{release_tracks_statement, Playable, CATALOGUE_RELEASE_TRACKS_MAX};
    use crate::catalogue_detail::{self, Kind};
    use crate::ingest_session_stage_policy::worker::secret;
    use crate::logging::{Level, LogRecord, Worker};
    use crate::postgres::{PgClient, PgConnect, PgQuery};
    use crate::worker_entry::{connect_fulfilment, connect_fulfilment_app, owner_playable};

    const TIMEOUT_SECS: u64 = 120;
    const RECHECK_TIMEOUT_SECS: u64 = 15;
    const MIRROR_STATEMENT_MS: u64 = 5_000;

    const READY_SQL: &str = "SELECT r.id, r.target_kind, r.target_mbid, r.title \
         FROM track_requests r WHERE r.status = 'fulfilled' OR EXISTS (\
           SELECT FROM fulfilment_job_requests m JOIN fulfilment_jobs j ON j.request_id = m.job_id \
           WHERE m.request_id = r.id AND j.state = 'playable') \
         ORDER BY (SELECT count(*) FROM track_request_supporters s WHERE s.request_id = r.id) DESC, \
           r.created_at, r.id";

    const REASONS_SQL: &str = "SELECT lower(target_mbid), \
           CASE WHEN bool_or(state NOT IN ('needs_review', 'playable', 'failed')) THEN 'fetch_pending' \
           ELSE (array_agg(COALESCE(job->'state'->>'reason', array_to_string(ARRAY(\
                   SELECT jsonb_array_elements_text(job->'state'->'reasons')), ',')) \
                 ORDER BY created_at DESC) FILTER (WHERE state IN ('failed', 'needs_review')))[1] END \
         FROM fulfilment_jobs WHERE target_kind = 'recording' AND lower(target_mbid) = ANY($1) \
         GROUP BY 1";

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
        // A transaction per release: Hyperdrive only keeps a statement limit inside one.
        async fn release(&self, mbid: &str) -> Result<Release, &'static str> {
            let mut mirror = self.mirror.lock().await;
            let tx = mirror.read_only_snapshot().await.map_err(|_| "mirror")?;
            let limit = i64::from(CATALOGUE_RELEASE_TRACKS_MAX);
            let params = [(&mbid as _, Type::TEXT), (&limit as _, Type::INT8)];
            let ((), rows, page) = try_join3(
                tx.set_local_statement_timeout(MIRROR_STATEMENT_MS),
                tx.query_typed(release_tracks_statement(), &params),
                catalogue_detail::read(&tx, Kind::ReleaseGroup, mbid, None),
            )
            .await
            .map_err(|_| "mirror")?;
            let track = |row: &tokio_postgres::Row| {
                Ok(Track {
                    disc: row.try_get("medium_no")?,
                    number: row.try_get("track_no")?,
                    mbid: row.try_get("recording_mbid")?,
                    title: row.try_get("title")?,
                })
            };
            let tracks: Result<_, tokio_postgres::Error> = rows.iter().map(track).collect();
            let tracks = tracks.map_err(|_| "mirror")?;
            Ok(Release { tracks, page })
        }

        async fn playable(&self, recordings: &[&str]) -> Result<Playable, &'static str> {
            let found = owner_playable(self.env, &self.app, recordings).await;
            found.map_err(|_| "playable")
        }

        async fn reasons(&self, recordings: &[&str]) -> Result<Reasons, &'static str> {
            let params = [(&recordings as _, Type::TEXT_ARRAY)];
            let rows = self.app.query_typed(REASONS_SQL, &params).await;
            let rows = rows.map_err(|_| "jobs")?;
            Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
        }

        async fn queue(&self, recording: &str) -> bool {
            let queued = self.store.queue_follow_up(recording, self.now).await;
            queued.unwrap_or(false)
        }

        fn emit(&self, level: Level, event: &str, fields: Value) {
            emit(level, event, self.trace, fields);
        }
    }

    async fn check(env: &Env, trace: &str, totals: &mut Totals) -> Result<(), &'static str> {
        let (app, mirror) = connect_fulfilment(env).await.map_err(|_| "database")?;
        let jobs = connect_fulfilment_app(env).await.map_err(|_| "database")?;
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
    fn a_track_matches_the_page_by_recording_or_title_only_when_playable() {
        let expected = [
            track(1, "same", "Renamed on the page"),
            track(2, "other-edition", " Busy Woman "),
            track(3, "silent", "Silent"),
            track(4, "absent", "Bad Reviews"),
        ];
        let page = json!({"tracks": [
            {"mbid": "same", "title": "One", "available": true},
            {"mbid": "sibling", "title": "BUSY WOMAN", "available": true},
            {"mbid": "silent", "title": "Silent", "available": false},
        ]});
        let missing: Vec<&str> = off_page(&expected, &page)
            .iter()
            .map(|t| t.mbid.as_str())
            .collect();
        assert_eq!(missing, ["silent", "absent"]);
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
