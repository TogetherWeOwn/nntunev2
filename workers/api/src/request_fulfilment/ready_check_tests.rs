use std::cell::RefCell;

use futures_util::FutureExt;
use serde_json::Value;

use super::fixtures::{block_on, deps, REC, REL};
use super::matching_tests::album_on;
use super::ready_check::{check, Deps, Reasons, Release, Request, Totals, Track};
use super::worker_tests::{complete, file, started_kinds};
use super::{run_tick, FulfilmentJob, FulfilmentStore, State, TargetKind, POLL_SECS};
use crate::catalogue::{Audio, Playable};
use crate::catalogue_detail::Page;
use crate::logging::{fields_from_json, Level};

#[derive(Default)]
struct Fake {
    reasons: Reasons,
    playable: Playable,
    page: Option<Page>,
    tracks: Vec<Track>,
    jobs: RefCell<Vec<FulfilmentJob>>,
    events: RefCell<Vec<(String, Value)>>,
}

impl Fake {
    fn queued(&self) -> Vec<String> {
        self.jobs
            .borrow()
            .iter()
            .map(|job| job.target.mbid.clone())
            .collect()
    }

    fn event(&self, name: &str) -> Vec<Value> {
        let events = self.events.borrow();
        let named = events.iter().filter(|(event, _)| event == name);
        named.map(|(_, fields)| fields.clone()).collect()
    }
}

impl Deps for Fake {
    async fn release(&self, mbid: &str) -> Result<Release, &'static str> {
        match mbid {
            "broken" => Err("mirror"),
            "stalled" => std::future::pending().await,
            REL => Ok(Release {
                tracks: self.tracks.clone(),
                page: self.page.clone(),
            }),
            _ => Ok(Release {
                tracks: vec![Track {
                    disc: 1,
                    number: 1,
                    mbid: format!("{mbid}-track"),
                    title: "Song".into(),
                }],
                page: None,
            }),
        }
    }

    async fn playable(&self, _: &[&str]) -> Result<Playable, &'static str> {
        Ok(self.playable.clone())
    }

    async fn reasons(&self, _: TargetKind, _: &[&str]) -> Result<Reasons, &'static str> {
        Ok(self.reasons.clone())
    }

    async fn queue(&self, kind: TargetKind, mbid: &str) -> bool {
        self.jobs.borrow_mut().push(super::follow_up(kind, mbid, 0));
        true
    }

    fn emit(&self, _: Level, event: &str, fields: Value) {
        fields_from_json(fields.clone()).unwrap();
        self.events.borrow_mut().push((event.to_owned(), fields));
    }
}

fn releases(mbids: &[&str]) -> Vec<Request> {
    let request = |mbid: &&str| Request {
        id: format!("request-{mbid}"),
        kind: "release".into(),
        mbid: (*mbid).to_owned(),
        title: "Album".into(),
        release: None,
        position: None,
    };
    mbids.iter().map(request).collect()
}

#[test]
fn a_release_that_cannot_be_read_is_logged_and_the_others_are_still_checked() {
    let (fake, mut totals) = (Fake::default(), Totals::default());
    let requests = releases(&["first", "broken", "last"]);
    let ran = check(&fake, &requests, 0, 5, &mut totals).now_or_never();
    assert!(ran.is_some());
    assert_eq!(fake.queued(), ["first-track", "last-track"]);
    assert_eq!((totals.checked, totals.skipped, totals.queued), (2, 1, 2));
    let skipped = fake.event("api.ready_check.skipped");
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0]["target_mbid"], "broken");
    assert_eq!(skipped[0]["stage"], "mirror");
}

#[test]
fn a_run_that_is_cut_off_keeps_the_follow_ups_it_queued() {
    let (fake, mut totals) = (Fake::default(), Totals::default());
    let requests = releases(&["first", "second", "stalled", "last"]);
    let cut_off = check(&fake, &requests, 0, 5, &mut totals).now_or_never();
    assert!(cut_off.is_none());
    assert_eq!(fake.queued(), ["first-track", "second-track"]);
    assert_eq!((totals.checked, totals.queued), (2, 2));
}

#[test]
fn successive_cutoffs_still_reach_every_release() {
    let fake = Fake::default();
    let requests = releases(&["first", "stalled", "third", "last"]);
    for hour in 0..4 {
        let mut totals = Totals::default();
        let cut_off = check(&fake, &requests, hour, 1, &mut totals).now_or_never();
        assert!(cut_off.is_none());
    }
    let mut queued = fake.queued();
    queued.sort();
    assert_eq!(queued, ["first-track", "last-track", "third-track"]);
}

#[test]
fn only_a_missing_or_retryable_follow_up_is_queued_while_there_is_room() {
    let reason = |mbid: &str, reason: &str| (format!("{mbid}-track"), Some(reason.to_owned()));
    let reasons = Reasons::from([
        reason("down", "source_unavailable"),
        reason("throttled", "source_throttled"),
        reason("refused", "source_rejected"),
        reason("waiting", "fetch_pending"),
    ]);
    let requests = releases(&["down", "refused", "throttled", "waiting", "new", "over"]);
    for (room, queued) in [
        (3, vec!["down-track", "throttled-track", "new-track"]),
        (0, vec![]),
    ] {
        let reasons = reasons.clone();
        let (fake, mut totals) = (
            Fake {
                reasons,
                ..Fake::default()
            },
            Totals::default(),
        );
        let ran = check(&fake, &requests, 0, room, &mut totals).now_or_never();
        assert!(ran.is_some());
        assert_eq!(fake.queued(), queued);
        assert_eq!(totals.checked, requests.len());
    }
}

fn album_tracks() -> Vec<Track> {
    [(1, REC), (2, "second")]
        .into_iter()
        .map(|(number, mbid)| Track {
            disc: 1,
            number,
            mbid: mbid.into(),
            title: format!("Song {number}"),
        })
        .collect()
}

fn album(songs: Vec<Track>) -> Fake {
    let tracks: Vec<_> = songs
        .iter()
        .map(|track| {
            serde_json::json!({
                "mbid": track.mbid, "title": track.title, "medium_no": track.disc,
                "track_no": track.number, "release_mbid": REL, "available": false
            })
        })
        .collect();
    let page = serde_json::from_value(serde_json::json!({
        "album": {"mbid": "group", "title": "Album", "art_url": "/art"},
        "requested": REL,
        "editions": [{"release": REL, "title": "Album", "countries": [], "tracks": tracks}]
    }))
    .unwrap();
    Fake {
        page: Some(Page::Album(page)),
        tracks: songs,
        ..Fake::default()
    }
}

fn copy_on(release: &str) -> Audio {
    Audio {
        release: Some(release.into()),
        track_id: Some("copy".into()),
        position: None,
    }
}

fn sibling_only() -> Fake {
    let mut fake = album(album_tracks());
    for track in album_tracks() {
        fake.playable.add(track.mbid, copy_on("sibling"));
    }
    fake
}

#[test]
fn a_song_is_missing_even_when_another_with_its_title_plays() {
    let mut songs = album_tracks();
    songs.push(Track {
        disc: 2,
        mbid: "mono".into(),
        ..songs[0].clone()
    });
    let mut fake = album(songs);
    for track in album_tracks() {
        let mut copy = copy_on(REL);
        copy.position = Some((track.disc, track.number));
        fake.playable.add(track.mbid, copy);
    }
    let mut totals = Totals::default();
    block_on(check(&fake, &releases(&[REL]), 0, 5, &mut totals));
    assert_eq!(fake.queued(), ["mono"]);
    assert_eq!((totals.matched, totals.short, totals.queued), (2, 1, 1));
}

#[test]
fn exact_position_hourly_check_reports_a_misplaced_single() {
    let mut fake = album(vec![album_tracks().remove(0)]);
    let mut copy = copy_on(REL);
    copy.position = Some((2, 3));
    fake.playable.add(REC.into(), copy);
    let mut totals = Totals::default();
    block_on(check(&fake, &releases(&[REL]), 0, 5, &mut totals));
    assert_eq!((totals.matched, totals.short), (0, 1));
    assert_eq!(fake.queued(), [REL]);
}

#[test]
fn every_disc_and_track_needs_its_own_copy_there() {
    const OTHER: &str = "second";
    let at = |disc, mbid: &str| Track {
        disc,
        number: 1,
        mbid: mbid.into(),
        title: "Intro".into(),
    };
    for (case, second, copies, matched, queued) in [
        (
            "both in place",
            OTHER,
            vec![(1, REC), (2, OTHER)],
            2,
            vec![],
        ),
        ("same title", OTHER, vec![(1, REC)], 1, vec![OTHER]),
        ("repeat in place", REC, vec![(1, REC), (2, REC)], 2, vec![]),
        ("repeat without disc 2", REC, vec![(1, REC)], 1, vec![REL]),
        ("nothing plays", OTHER, vec![], 0, vec![REC, OTHER]),
    ] {
        let mut fake = album(vec![at(1, REC), at(2, second)]);
        for (disc, mbid) in copies {
            let mut copy = copy_on(REL);
            copy.position = Some((disc, 1));
            fake.playable.add(mbid.into(), copy);
        }
        let mut totals = Totals::default();
        block_on(check(&fake, &releases(&[REL]), 0, 5, &mut totals));
        assert_eq!((totals.tracks, totals.matched), (2, matched), "{case}");
        assert_eq!(fake.queued(), queued, "{case}");
    }
}

#[test]
fn ready_release_with_only_sibling_audio_fetches_the_requested_edition() {
    let fake = sibling_only();
    let mut totals = Totals::default();
    let requests = releases(&[REL, "later"]);
    block_on(check(&fake, &requests[..1], 0, 0, &mut totals));
    assert!(fake.queued().is_empty());
    assert_eq!(totals.errors, 1);
    let mut totals = Totals::default();
    block_on(check(&fake, &requests, 0, 1, &mut totals));
    assert_eq!(fake.queued(), [REL]);
    assert_eq!((totals.matched, totals.queued, totals.errors), (0, 1, 1));
    assert_eq!(
        fake.event("api.ready_check.explained")[0]["target_mbid"],
        REL
    );
    let worker = deps(album_on(REL));
    let job = fake.jobs.borrow().first().unwrap().clone();
    assert_eq!(job.target.kind, TargetKind::Release);
    assert!(block_on(worker.store.insert(&job)).unwrap());
    block_on(run_tick(&worker, 0)).unwrap();
    assert_eq!(
        started_kinds(&worker),
        [(nntune_music_source::FetchKind::Album, "alb-1".into())]
    );
    complete(&worker, &job.request_id, vec![file("f1", 1), file("f2", 2)]);
    block_on(run_tick(&worker, POLL_SECS)).unwrap();
    block_on(run_tick(&worker, POLL_SECS)).unwrap();
    assert_eq!(
        worker.store.job(&job.request_id).unwrap().state,
        State::Playable
    );
    let sent = worker.ingest.submitted.borrow();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|f| f.release_mbid.as_deref() == Some(REL)));
    assert!(worker.store.fulfilled().is_empty() && worker.store.notices().is_empty());
}

#[test]
fn a_missing_edition_reports_its_own_job_reason_on_later_checks() {
    for reason in ["fetch_pending", "album_tracklist_mismatch", "not_on_source"] {
        let mut fake = sibling_only();
        fake.reasons.insert(REL.into(), Some(reason.into()));
        let mut totals = Totals::default();
        block_on(check(&fake, &releases(&[REL]), 0, 2, &mut totals));
        assert_eq!((totals.errors, totals.queued), (0, 0));
        let event = &fake.event("api.ready_check.explained")[0];
        for field in ["track_01", "track_02"] {
            assert!(event[field].as_str().unwrap().contains(reason));
        }
    }
}
