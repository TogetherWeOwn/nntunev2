use serde_json::{json, Value};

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

/// The listed tracks the page does not show playable at their own disc and track.
pub(super) fn off_page<'a>(expected: &'a [Track], page: &Value) -> Vec<&'a Track> {
    let shown = page["tracks"].as_array().map_or(&[][..], Vec::as_slice);
    let on_page = |want: &Track| {
        shown.iter().any(|track| {
            track["available"] == true
                && track["medium_no"] == want.disc
                && track["track_no"] == want.number
                && track["mbid"] == want.mbid.as_str()
        })
    };
    expected.iter().filter(|track| !on_page(track)).collect()
}

fn song_plays(
    playable: &crate::catalogue::Playable,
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

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) use run::{on_the_hour, run};

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
mod run {
    use std::collections::{HashMap, HashSet};
    use std::time::Duration;

    use futures_util::future::{select, Either};
    use futures_util::stream::{self, StreamExt, TryStreamExt};
    use serde_json::{json, Value};
    use tokio_postgres::types::Type;
    use worker::Env;

    use super::super::fair_share::SourceBudget;
    use super::super::{follow_up, FulfilmentStore, PgFulfilmentStore};
    use super::{off_page, Gap, Short, Track};
    use crate::catalogue::{release_tracks_statement, CATALOGUE_RELEASE_TRACKS_MAX};
    use crate::catalogue_detail::{self, Kind, Page};
    use crate::logging::{LogRecord, Worker};
    use crate::postgres::{PgClient, PgQuery};
    use crate::worker_entry::{connect_fulfilment, owner_playable};

    const TIMEOUT_SECS: u64 = 120;
    const AHEAD: usize = 8;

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
         GROUP BY r.id, s.release_mbid, 6, 7 ORDER BY count(*) DESC, r.created_at, r.id";

    const REASONS_SQL: &str = "SELECT lower(target_mbid), \
           CASE WHEN bool_or(state NOT IN ('needs_review', 'playable', 'failed')) THEN 'fetch_pending' \
           ELSE (array_agg(COALESCE(job->'state'->>'reason', array_to_string(ARRAY(\
                   SELECT jsonb_array_elements_text(job->'state'->'reasons')), ',')) \
                 ORDER BY created_at DESC) FILTER (WHERE state IN ('failed', 'needs_review')))[1] END \
         FROM fulfilment_jobs WHERE target_kind = 'recording' AND lower(target_mbid) = ANY($1) \
         GROUP BY 1";

    const RECENT_JOBS_SQL: &str = "SELECT count(*) FROM fulfilment_jobs WHERE created_at > $1";

    pub(crate) fn on_the_hour(scheduled_millis: f64) -> bool {
        (scheduled_millis / 60_000.0).floor() % 60.0 == 0.0
    }

    fn emit(level: crate::logging::Level, event: &str, trace: &str, fields: Value) {
        let record = crate::logging::fields_from_json(fields).and_then(|fields| {
            let now = worker::Date::now().as_millis();
            LogRecord::new(Worker::Api, level, trace, event, fields, now)
        });
        let Ok(line) = record.map(|record| record.to_json_line()) else {
            worker::console_error!("ready check record refused: {}", event);
            return;
        };
        match level {
            crate::logging::Level::Error => worker::console_error!("{line}"),
            crate::logging::Level::Warn => worker::console_warn!("{line}"),
            _ => worker::console_log!("{line}"),
        }
    }

    pub(crate) async fn run(env: &Env) {
        let trace = crate::logging::resolve_trace_id(None);
        let limit = worker::Delay::from(Duration::from_secs(TIMEOUT_SECS));
        let checked = match select(std::pin::pin!(check(env, &trace)), limit).await {
            Either::Left((checked, _)) => checked,
            Either::Right(_) => Err("timeout"),
        };
        if let Err(stage) = checked {
            let fields = json!({ "stage": stage });
            let level = crate::logging::Level::Error;
            emit(level, "api.ready_check.failed", &trace, fields);
        }
    }

    struct Request {
        id: String,
        kind: String,
        mbid: String,
        title: String,
        release: Option<String>,
        position: Option<(i16, i16)>,
    }

    type Release = (Vec<Track>, Option<Page>);

    async fn release(mirror: &PgClient, mbid: &str) -> Result<Release, &'static str> {
        let limit = i64::from(CATALOGUE_RELEASE_TRACKS_MAX);
        let titles = crate::catalogue::track_titles(mirror).await;
        let rows = mirror
            .query_typed(
                release_tracks_statement(titles),
                &[(&mbid, Type::TEXT), (&limit, Type::INT8)],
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
        let page = catalogue_detail::read(mirror, Kind::ReleaseGroup, mbid, None).await;
        Ok((tracks.map_err(|_| "mirror")?, page.map_err(|_| "mirror")?))
    }

    async fn check(env: &Env, trace: &str) -> Result<(), &'static str> {
        let (app, mirror) = connect_fulfilment(env).await.map_err(|_| "database")?;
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

        let wanted: HashSet<&str> = requests
            .iter()
            .filter(|r| r.kind == "release")
            .map(|r| r.mbid.as_str())
            .collect();
        let mirror = &mirror;
        let releases: HashMap<&str, Release> = stream::iter(wanted)
            .map(|mbid| async move { Ok::<_, &'static str>((mbid, release(mirror, mbid).await?)) })
            .buffered(AHEAD)
            .try_collect()
            .await?;
        let singles: HashMap<&str, Track> = requests
            .iter()
            .filter(|r| r.kind == "recording")
            .map(|r| {
                let track = Track {
                    disc: 1,
                    number: 1,
                    mbid: r.mbid.clone(),
                    title: r.title.clone(),
                };
                (r.id.as_str(), track)
            })
            .collect();

        let mut recordings: HashSet<&str> = singles.values().map(|t| t.mbid.as_str()).collect();
        for (tracks, page) in releases.values() {
            recordings.extend(tracks.iter().map(|t| t.mbid.as_str()));
            recordings.extend(page.iter().flat_map(|page| page.recordings()));
        }
        let recordings: Vec<&str> = recordings.into_iter().collect();
        let playable = owner_playable(env, &app, &recordings)
            .await
            .map_err(|_| "playable")?;
        let untitled = HashMap::new();
        let pages: HashMap<&str, (&[Track], Value)> = releases
            .iter()
            .map(|(mbid, (tracks, page))| {
                let page = page.clone();
                let page = page.map_or(Value::Null, |p| {
                    p.render(
                        &playable,
                        &untitled,
                        false,
                        &Default::default(),
                        &Default::default(),
                    )
                });
                (*mbid, (tracks.as_slice(), page))
            })
            .collect();

        let (mut total, mut matched) = (0, 0);
        let mut short = Vec::new();
        for r in &requests {
            let (expected, missing): (usize, Vec<&Track>) = match singles.get(r.id.as_str()) {
                Some(track) => {
                    let gone = !super::song_plays(
                        &playable,
                        &track.mbid,
                        r.release.as_deref(),
                        r.position,
                    );
                    (1, gone.then_some(track).into_iter().collect())
                }
                None => {
                    let (tracks, page) = &pages[r.mbid.as_str()];
                    (tracks.len(), off_page(tracks, page))
                }
            };
            total += expected;
            matched += expected - missing.len();
            if !missing.is_empty() || expected == 0 {
                short.push((r, expected, missing));
            }
        }

        let absent: Vec<&str> = short
            .iter()
            .flat_map(|(_, _, missing)| missing)
            .filter(|t| !playable.contains(&t.mbid))
            .map(|t| t.mbid.as_str())
            .collect();
        let rows = app
            .query_typed(REASONS_SQL, &[(&absent, Type::TEXT_ARRAY)])
            .await
            .map_err(|_| "jobs")?;
        let mut jobs: HashMap<String, Option<String>> =
            rows.iter().map(|row| (row.get(0), row.get(1))).collect();

        let now = i64::try_from(worker::Date::now().as_millis() / 1000).map_err(|_| "clock")?;
        let var = |name: &str| env.var(name).ok().map(|value| value.to_string());
        let hour = now - 3600;
        let recent: i64 = app
            .query_typed_one(RECENT_JOBS_SQL, &[(&hour, Type::INT8)])
            .await
            .map_err(|_| "jobs")?
            .get(0);
        let budget = SourceBudget::from_vars(var).max_jobs_per_hour;
        let mut room = budget.saturating_sub(u32::try_from(recent).unwrap_or(u32::MAX));
        if crate::music_source_runtime::source_config_from_env(env).is_err() {
            room = 0;
        }
        let store = PgFulfilmentStore::new(app);
        let mut queued = 0;
        for (r, _, missing) in &short {
            for track in missing.iter().filter(|_| r.kind == "release") {
                if room == 0 || playable.contains(&track.mbid) || jobs.contains_key(&track.mbid) {
                    continue;
                }
                if let Ok(true) = store.insert(&follow_up(&track.mbid, now)).await {
                    jobs.insert(track.mbid.clone(), Some("fetch_pending".to_owned()));
                    (room, queued) = (room - 1, queued + 1);
                }
            }
        }

        let mut errors = 0;
        for (r, expected, missing) in &short {
            let missing = missing.iter().map(|track| {
                let gap = if playable.contains(&track.mbid) {
                    Gap::InLibrary
                } else {
                    match jobs.get(&track.mbid) {
                        Some(Some(reason)) => Gap::Reason(reason.clone()),
                        _ => Gap::Unexplained,
                    }
                };
                (*track, gap)
            });
            let (level, event, mut fields) = Short {
                request: &r.id,
                kind: &r.kind,
                mbid: &r.mbid,
                title: &r.title,
                total: *expected,
                missing: missing.collect(),
            }
            .event();
            if let Some(release) = &r.release {
                fields["release_mbid"] = json!(release);
            }
            errors += usize::from(level == crate::logging::Level::Error);
            emit(level, event, trace, fields);
        }
        let fields = json!({
            "ready": requests.len(),
            "tracks": total,
            "matched": matched,
            "short": short.len(),
            "errors": errors,
            "follow_ups_queued": queued,
        });
        let level = crate::logging::Level::Info;
        emit(level, "api.ready_check.done", trace, fields);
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
    fn a_position_is_filled_only_by_its_own_playable_recording() {
        let expected = [
            track(1, "same", "Renamed on the page"),
            track(2, "clean", " Busy Woman "),
            track(3, "silent", "Silent"),
            track(4, "absent", "Bad Reviews"),
        ];
        let page = json!({"tracks": [
            {"medium_no": 1, "track_no": 1, "mbid": "same", "title": "One", "available": true},
            {"medium_no": 1, "track_no": 2, "mbid": "explicit", "title": "BUSY WOMAN", "available": true},
            {"medium_no": 1, "track_no": 3, "mbid": "silent", "title": "Silent", "available": false},
        ]});
        let missing: Vec<&str> = off_page(&expected, &page)
            .iter()
            .map(|t| t.mbid.as_str())
            .collect();
        assert_eq!(missing, ["clean", "silent", "absent"]);
    }

    #[test]
    fn every_listed_disc_and_track_needs_its_own_recording_shown_there() {
        let at = |disc, mbid: &str| Track {
            disc,
            number: 1,
            mbid: mbid.into(),
            title: "Intro".into(),
        };
        let row = |disc, mbid: &str| json!({"medium_no": disc, "track_no": 1, "mbid": mbid, "title": "Intro", "available": true});
        for (case, second, shown, gaps) in [
            (
                "same title missing B",
                "B",
                vec![row(1, "A")],
                vec![(2, "B")],
            ),
            (
                "repeat missing disc 2",
                "A",
                vec![row(1, "A")],
                vec![(2, "A")],
            ),
            (
                "swapped A and B",
                "B",
                vec![row(1, "B"), row(2, "A")],
                vec![(1, "A"), (2, "B")],
            ),
            ("valid repeat", "A", vec![row(1, "A"), row(2, "A")], vec![]),
            (
                "A and B in place",
                "B",
                vec![row(1, "A"), row(2, "B")],
                vec![],
            ),
            ("nothing shown", "B", vec![], vec![(1, "A"), (2, "B")]),
        ] {
            let expected = [at(1, "A"), at(2, second)];
            let page = json!({ "tracks": shown });
            let missing: Vec<(i16, &str)> = off_page(&expected, &page)
                .iter()
                .map(|t| (t.disc, t.mbid.as_str()))
                .collect();
            assert_eq!(missing, gaps, "{case}");
        }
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
