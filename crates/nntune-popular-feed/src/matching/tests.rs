use super::*;
use crate::Entry;
use nntune_music_source::MbRecording;
use std::cell::RefCell;

const REC: &str = "8538e728-ca0b-4321-b7e5-cff6565dd4c0";
const MERGED: &str = "c4a72fcd-e291-43c8-a546-9ce1764ff31b";
const OTHER: &str = "0b2f8a3e-6d1c-4f5a-9e7b-3c2d1a0f9e8d";
const ARTIST: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";
const GUEST: &str = "f27ec8db-af05-4f36-916e-3d57f91ecf5e";
const ISRC: &str = "GBAYE0601498";

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let std::task::Poll::Ready(v) = std::future::Future::poll(std::pin::pin!(f), &mut cx) else {
        panic!("fakes never pend")
    };
    v
}

fn recording(mbid: &str, isrcs: &[&str]) -> MbRecording {
    MbRecording {
        recording_mbid: mbid.into(),
        artist_name: "Artist".into(),
        title: "Song".into(),
        length_ms: Some(200_000),
        isrcs: isrcs.iter().map(|i| i.to_string()).collect(),
    }
}

/// Mirror fake: `credits` maps a looked-up MBID to its canonical credit.
#[derive(Default)]
struct Fake {
    credits: Vec<(&'static str, Credit)>,
    evidence: MbEvidence,
    fail: bool,
    tracks: RefCell<Vec<SourceTrack>>,
}

impl Mirror for Fake {
    async fn recording(&self, mbid: &str) -> Result<Option<Credit>, FeedError> {
        let hit = self.credits.iter().find(|(m, _)| *m == mbid);
        Ok(hit.map(|(_, c)| c.clone()))
    }
    async fn evidence(&self, track: &SourceTrack) -> Result<MbEvidence, FeedError> {
        self.tracks.borrow_mut().push(track.clone());
        match self.fail {
            true => Err(FeedError::Store),
            false => Ok(self.evidence.clone()),
        }
    }
}

fn credit(mbid: &str, artists: &[&str]) -> Credit {
    Credit {
        recording_mbid: mbid.into(),
        artist_mbids: artists.iter().map(|a| a.to_string()).collect(),
    }
}

fn candidate(isrc: Option<&str>, mbid: Option<&str>) -> Candidate {
    let entry = Entry {
        position: 3,
        artist: "Artist".into(),
        title: "Song".into(),
        isrc: isrc.map(Into::into),
        recording_mbid: mbid.map(Into::into),
        ..Entry::default()
    };
    Candidate { entry, charts: 1 }
}

fn hit(mbid: &str, basis: Basis) -> Resolution {
    Resolution::Matched {
        recording_mbid: mbid.into(),
        basis,
    }
}

fn run(c: &Candidate, settings: &Settings, mirror: &Fake) -> Result<Resolution, FeedError> {
    block_on(resolve(c, settings, mirror))
}

fn plain(c: &Candidate, mirror: &Fake) -> Result<Resolution, FeedError> {
    run(c, &Settings::default(), mirror)
}

#[test]
fn a_given_mbid_matches_once_the_mirror_confirms_it_and_follows_merges() {
    let mut mirror = Fake::default();
    mirror.credits.push((MERGED, credit(REC, &[ARTIST])));
    let c = candidate(None, Some(MERGED));
    assert_eq!(plain(&c, &mirror), Ok(hit(REC, Basis::Mbid)));
    assert!(mirror.tracks.borrow().is_empty(), "no evidence lookup");

    let unknown = candidate(None, Some(OTHER));
    let want = Resolution::Review(vec![ReviewReason::NoCandidate]);
    assert_eq!(plain(&unknown, &mirror), Ok(want));
}

#[test]
fn a_malformed_mbid_falls_through_to_the_matcher() {
    let mut mirror = Fake::default();
    mirror.evidence.recordings_for_isrc = vec![recording(REC, &[ISRC])];
    mirror.credits.push((REC, credit(REC, &[ARTIST])));
    let c = candidate(Some(ISRC), Some("8538E728-CA0B-4321-B7E5-CFF6565DD4C0"));
    assert_eq!(plain(&c, &mirror), Ok(hit(REC, Basis::Isrc)));
}

#[test]
fn an_isrc_naming_one_recording_matches() {
    let mut mirror = Fake::default();
    mirror.evidence.recordings_for_isrc = vec![recording(REC, &[ISRC])];
    mirror.credits.push((REC, credit(REC, &[ARTIST])));
    let c = candidate(Some(ISRC), None);
    assert_eq!(plain(&c, &mirror), Ok(hit(REC, Basis::Isrc)));
    let track = &mirror.tracks.borrow()[0];
    assert_eq!(track.isrc.as_ref().map(Isrc::as_str), Some(ISRC));
    assert_eq!(track.source_id.as_str(), "popular-feed.3");
    assert_eq!((track.duration_ms, &track.upc), (None, &None));
}

#[test]
fn a_chart_mbid_and_isrc_naming_different_recordings_wait_for_review() {
    let mut mirror = Fake::default();
    mirror.evidence.recordings_for_isrc = vec![recording(OTHER, &[ISRC])];
    mirror.credits.push((REC, credit(REC, &[ARTIST])));
    mirror.credits.push((OTHER, credit(OTHER, &[ARTIST])));
    let c = candidate(Some(ISRC), Some(REC));
    assert_eq!(plain(&c, &mirror), Ok(Resolution::IdConflict));
    // The ISRC's recording was merged into the chart MBID's: they agree.
    mirror.credits[1] = (OTHER, credit(REC, &[ARTIST]));
    assert_eq!(plain(&c, &mirror), Ok(hit(REC, Basis::Mbid)));
    // An ISRC the matcher cannot settle leaves the MBID to decide.
    mirror.evidence = MbEvidence::default();
    assert_eq!(plain(&c, &mirror), Ok(hit(REC, Basis::Mbid)));
}

#[test]
fn an_ambiguous_isrc_waits_for_review() {
    let mut mirror = Fake::default();
    mirror.evidence.recordings_for_isrc = vec![recording(REC, &[ISRC]), recording(OTHER, &[ISRC])];
    let c = candidate(Some(ISRC), None);
    let want = Resolution::Review(vec![ReviewReason::IsrcAmbiguous]);
    assert_eq!(plain(&c, &mirror), Ok(want));
}

#[test]
fn artist_and_title_alone_never_auto_match() {
    let mut mirror = Fake::default();
    mirror.evidence.recordings_for_artist_title = vec![recording(REC, &[])];
    mirror.credits.push((REC, credit(REC, &[ARTIST])));
    let want = Resolution::Review(vec![ReviewReason::ArtistTitleLengthUnknown]);
    assert_eq!(plain(&candidate(None, None), &mirror), Ok(want));

    mirror.evidence = MbEvidence::default();
    let none = Resolution::Review(vec![ReviewReason::NoCandidate]);
    assert_eq!(plain(&candidate(None, None), &mirror), Ok(none));
}

#[test]
fn an_isrc_match_the_mirror_cannot_credit_waits_for_review() {
    let mut mirror = Fake::default();
    mirror.evidence.recordings_for_isrc = vec![recording(REC, &[ISRC])];
    let want = Resolution::Review(vec![ReviewReason::NoCandidate]);
    assert_eq!(plain(&candidate(Some(ISRC), None), &mirror), Ok(want));
}

#[test]
fn the_blocklist_covers_the_full_mb_credit_and_the_chart_credit() {
    let mut mirror = Fake::default();
    mirror.credits.push((REC, credit(REC, &[ARTIST, GUEST])));
    let settings = Settings {
        blocked_artists: vec![GUEST.into()],
        ..Settings::default()
    };
    let c = candidate(None, Some(REC));
    assert_eq!(run(&c, &settings, &mirror), Ok(Resolution::BlockedArtist));

    let mut charted = candidate(None, Some(REC));
    charted.entry.artist_mbids = vec![OTHER.to_ascii_uppercase()];
    let settings = Settings {
        blocked_artists: vec![OTHER.into()],
        ..Settings::default()
    };
    assert_eq!(
        run(&charted, &settings, &mirror),
        Ok(Resolution::BlockedArtist)
    );
}

#[test]
fn resolve_all_keeps_order_lists_each_match_once_and_stops_on_a_mirror_failure() {
    let mut mirror = Fake::default();
    mirror.credits.push((REC, credit(REC, &[ARTIST])));
    let picked = vec![candidate(None, Some(REC)), candidate(None, None)];
    let out = block_on(resolve_all(picked.clone(), &Settings::default(), &mirror)).unwrap();
    let resolutions: Vec<_> = out.iter().map(|r| &r.resolution).collect();
    let review = Resolution::Review(vec![ReviewReason::NoCandidate]);
    assert_eq!(resolutions, [&hit(REC, Basis::Mbid), &review]);
    assert_eq!(out[0].candidate, picked[0]);
    let other = Resolved {
        candidate: picked[0].clone(),
        resolution: hit(OTHER, Basis::Isrc),
    };
    let listed = [out[0].clone(), out[1].clone(), other, out[0].clone()];
    assert_eq!(matched(&listed), [REC, OTHER]);

    mirror.fail = true;
    let err = block_on(resolve_all(picked, &Settings::default(), &mirror));
    assert_eq!(err, Err(FeedError::Store));
}
