use std::cell::RefCell;

use futures_util::FutureExt;
use serde_json::Value;

use super::ready_check::{check, Deps, Reasons, Release, Request, Totals, Track};
use crate::catalogue::Playable;
use crate::logging::{fields_from_json, Level};

#[derive(Default)]
struct Fake {
    reasons: Reasons,
    queued: RefCell<Vec<String>>,
    events: RefCell<Vec<(String, Value)>>,
}

impl Fake {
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
        Ok(Playable::default())
    }

    async fn reasons(&self, _: &[&str]) -> Result<Reasons, &'static str> {
        Ok(self.reasons.clone())
    }

    async fn queue(&self, recording: &str) -> bool {
        self.queued.borrow_mut().push(recording.to_owned());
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
    };
    mbids.iter().map(request).collect()
}

#[test]
fn a_release_that_cannot_be_read_is_logged_and_the_others_are_still_checked() {
    let (fake, mut totals) = (Fake::default(), Totals::default());
    let requests = releases(&["first", "broken", "last"]);
    let ran = check(&fake, &requests, 0, 5, &mut totals).now_or_never();
    assert!(ran.is_some());
    assert_eq!(*fake.queued.borrow(), ["first-track", "last-track"]);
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
    assert_eq!(*fake.queued.borrow(), ["first-track", "second-track"]);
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
    let mut queued = fake.queued.into_inner();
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
        assert_eq!(*fake.queued.borrow(), queued);
        assert_eq!(totals.checked, requests.len());
    }
}
