use nntune_music_source::{
    MatchBasis, MatchOutcome, MbListedTrack, MbTracklist, MusicSourceError, ReviewReason,
    SourceTrack, Upc,
};

use super::fixtures::{block_on, deps, enqueue, isrc_match, recording, track, Deps, REC, REL};
use super::matching::match_target;
use super::transitions::THROTTLE_DEADLINE_SECS;
use super::*;

const OTHER: &str = "33333333-3333-4333-8333-333333333333";
const UPC: &str = "012345678905";

fn matched(d: &Deps, target: Target, now: i64) -> FulfilmentJob {
    enqueue(d, "r1", target);
    let job = d.store.job("r1").unwrap();
    block_on(match_target(d, job, now)).unwrap()
}

fn release() -> Target {
    Target {
        kind: TargetKind::Release,
        mbid: REL.into(),
    }
}

/// A barcode match placing the requested recording on `release_mbid`.
pub(super) fn album_on(release_mbid: &str) -> MatchOutcome {
    let (release_mbid, recording_mbid) = (release_mbid.into(), REC.into());
    MatchOutcome::Match {
        release_mbid,
        recording_mbid,
        medium_no: 1,
        track_no: 1,
    }
}

/// The scope and confirmed release of a job moved to fetching.
fn fetching(job: &FulfilmentJob) -> (FetchScope, Option<&str>) {
    let State::Fetching { scope, chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    (*scope, chosen.release_mbid.as_deref())
}

/// A job parked because the source does not carry its target.
fn parked(job: &FulfilmentJob) -> bool {
    let reason = "not_on_source".to_string();
    job.state == State::Failed { reason } && job.due_at > job.updated_at
}

/// The reasons of a job waiting for review.
fn why(job: &FulfilmentJob) -> Vec<&str> {
    let State::NeedsReview { reasons, .. } = &job.state else {
        panic!("{job:?}")
    };
    reasons.iter().map(String::as_str).collect()
}

#[test]
fn a_confirmed_recording_match_moves_to_fetching_the_track() {
    let job = matched(&deps(isrc_match()), recording(), 3);
    assert_eq!(fetching(&job), (FetchScope::Track, None));
    assert!(job.state.source_job_id().is_none() && !job.state.holds_source_slot());
    let State::Fetching { chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(chosen.candidate.source_id, "t1");
    assert_eq!(chosen.recording_mbid.as_deref(), Some(REC));
    assert_eq!(job.due_at, 3);
}

#[test]
fn a_release_match_fetches_the_album_and_full_album_widens_human_recordings() {
    let job = matched(&deps(album_on(REL)), release(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));
    let mut d = deps(album_on(REL));
    d.settings.fetch_full_album = true;
    let job = matched(&d, recording(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));

    let mut d = deps(album_on(REL));
    d.settings.fetch_full_album = true;
    let id = auto_popular_request_id(&recording());
    let auto = enqueue_request(&d, &id, recording(), Requester::AutoFeed, 0);
    assert_eq!(block_on(auto), Ok(EnqueueOutcome::Queued));
    let job = block_on(match_target(&d, d.store.job(&id).unwrap(), 0)).unwrap();
    assert_eq!(fetching(&job), (FetchScope::Track, Some(REL)));
    let mut d = deps(isrc_match());
    d.settings.fetch_full_album = true;
    let job = matched(&d, recording(), 0);
    assert_eq!(fetching(&job), (FetchScope::Track, None));
}

#[test]
fn unsure_matches_wait_for_review_with_reasons() {
    let reasons = vec![ReviewReason::IsrcLengthMismatch];
    let unsure = MatchOutcome::NeedsReview { reasons };
    let job = matched(&deps(unsure), recording(), 0);
    assert_eq!(why(&job), ["isrc_length_mismatch"]);
    let other = MatchOutcome::RecordingMatch {
        recording_mbid: OTHER.into(),
        basis: MatchBasis::ArtistTitleLength,
    };
    // Every candidate is some other recording: the source does not carry it.
    assert!(parked(&matched(&deps(other), recording(), 0)));
    assert!(parked(&matched(&deps(isrc_match()), release(), 0)));
    assert!(parked(&matched(&deps(album_on(OTHER)), release(), 0)));
}

#[test]
fn a_shared_isrc_resolves_only_when_the_requested_recording_carries_it() {
    let shared = || MatchOutcome::NeedsReview {
        reasons: vec![ReviewReason::IsrcAmbiguous],
    };
    let job = matched(&deps(shared()), recording(), 0);
    assert_eq!(why(&job), ["isrc_ambiguous"]);
    let mut d = deps(shared());
    d.mirror.carriers = vec![REC.into()];
    let job = matched(&d, recording(), 0);
    assert_eq!(fetching(&job), (FetchScope::Track, None));
    let mut d = deps(shared());
    d.mirror.carriers = vec![REC.into()];
    let job = matched(&d, release(), 0);
    assert_eq!(why(&job), ["isrc_ambiguous"]);
}

#[test]
fn review_lists_are_bounded_and_unknown_targets_fail() {
    let mut d = deps(isrc_match());
    d.source.results.clear();
    assert!(parked(&matched(&d, recording(), 0)));
    let mut d = deps(isrc_match());
    let hits = (0..20).map(|n| track(&format!("u{n}"), 1)).collect();
    let doubt = MatchOutcome::NeedsReview {
        reasons: vec![ReviewReason::ArtistTitleAmbiguous],
    };
    (0..20).for_each(|n| {
        d.mirror.outcomes.insert(format!("u{n}"), doubt.clone());
    });
    d.source.results.insert("GBAAA0000001".into(), hits);
    let text = "Artist/Title".to_string();
    d.source.results.insert(text, vec![track("t1", 1)]);
    let job = matched(&d, recording(), 0);
    let State::NeedsReview { candidates, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(
        (candidates.len(), d.source.searches.borrow().len()),
        (20, 1)
    );

    let mut unknown = recording();
    unknown.mbid = OTHER.into();
    let job = matched(&deps(isrc_match()), unknown, 0);
    let reason = "target_not_in_mirror".to_string();
    assert_eq!(job.state, State::Failed { reason });
}

#[test]
fn search_errors_back_off_wait_or_fail() {
    let mut d = deps(isrc_match());
    d.settings.max_attempts = 99;
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Transport; 6];
    let mut job = matched(&d, recording(), 0);
    assert_eq!(job.state, State::Queued);
    assert_eq!((job.attempts, job.due_at), (1, 2 * POLL_SECS));
    assert_eq!(job.last_error.as_deref(), Some("source_unavailable"));
    for (attempts, due) in [(2, 240), (3, 480), (4, 960), (5, 1920), (6, 3600)] {
        job = block_on(match_target(&d, job, 0)).unwrap();
        assert_eq!((job.attempts, job.due_at), (attempts, due));
    }
    let retry_after_s = None;
    let cap = MusicSourceError::ConcurrencyCapReached { retry_after_s };
    d.source.errors.borrow_mut().push(cap);
    let job = block_on(match_target(&d, job, 0)).unwrap();
    assert_eq!((job.attempts, job.due_at), (6, POLL_SECS));

    let retry_after_s = Some(30);
    let limited = MusicSourceError::RateLimited { retry_after_s };
    let d = deps(isrc_match());
    *d.source.errors.borrow_mut() = vec![limited; 3];
    let mut job = matched(&d, recording(), 1_000);
    job.created_at = 1_000;
    assert_eq!((job.attempts, job.due_at), (0, 1_030));
    let job = block_on(match_target(&d, job, THROTTLE_DEADLINE_SECS)).unwrap();
    assert_eq!((job.state.as_str(), job.attempts), ("queued", 0));
    let job = block_on(match_target(&d, job, THROTTLE_DEADLINE_SECS + 1_000)).unwrap();
    let reason = "source_throttled".to_string();
    assert_eq!(job.state, State::Failed { reason });

    let d = deps(isrc_match());
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Unauthorized];
    let reason = "source_rejected".to_string();
    assert_eq!(matched(&d, recording(), 0).state, State::Failed { reason });
    let mut d = deps(isrc_match());
    d.settings.max_attempts = 1;
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Transport];
    let reason = "source_unavailable".to_string();
    assert_eq!(matched(&d, recording(), 0).state, State::Failed { reason });
}

#[test]
fn a_release_match_without_a_source_album_is_not_on_the_source() {
    let mut d = deps(album_on(REL));
    let mut albumless = track("t1", 1);
    albumless.album_source_id = None;
    let isrc = "GBAAA0000001".to_string();
    d.source.results.insert(isrc, vec![albumless]);
    assert!(parked(&matched(&d, release(), 0)));
}

#[test]
fn compilation_copies_do_not_use_up_the_review_cap_before_the_album() {
    // Real case (Eternal Atake, ISRC USAT22001372): the source lists the
    // recording on compilations before the album, and the cap is 20.
    let mut d = deps(isrc_match());
    let copies = |n| {
        let mut copy = track(&format!("c{n}"), 1);
        (copy.artist, copy.album) = ("Gaming Tracks".into(), Some("2020 Vibes".into()));
        copy
    };
    let mut hits: Vec<_> = (0..25).map(copies).collect();
    hits.push(track("t1", 1));
    d.source.results.insert("GBAAA0000001".into(), hits);
    let job = matched(&d, recording(), 0);
    let State::Fetching { chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(chosen.candidate.source_id, "t1");
}

const MISSING: &str = "33333333-3333-4333-8333-333333333334";
const ZAMA_UPC: &str = "602445000011";
const ZAMA_UPC_DELUXE: &str = "602445000028";

fn zama_track(source_id: &str, upc: &str, no: u32, title: &str, ms: u32) -> SourceTrack {
    let mut t = track(source_id, no);
    t.upc = Some(Upc::parse(upc).unwrap());
    t.isrc = None;
    t.artist = "Die Antwoord".into();
    t.album = Some("ZAMA ZAMA".into());
    (t.title, t.duration_ms) = (title.into(), Some(ms));
    t
}

fn zama_release_tracklist(second_ms: u32) -> MbTracklist {
    let at = |no, title: &str, ms| MbListedTrack {
        medium_no: 1,
        track_no: no,
        recording_mbid: if no == 1 { REC.into() } else { OTHER.into() },
        title: title.into(),
        length_ms: Some(ms),
    };
    MbTracklist {
        release_mbid: REL.into(),
        artist: "Die Antwoord".into(),
        tracks: vec![at(1, "STIEK UIT", 204_000), at(2, "UGLY BOY", second_ms)],
    }
}

/// ZAMA ZAMA: no ISRC in the mirror; the source has the album under two barcodes.
fn zama(second_ms: u32) -> Deps {
    let mut d = deps(MatchOutcome::NeedsReview { reasons: vec![] });
    let hints = TargetHints {
        isrcs: vec![],
        barcodes: vec![],
        artist: Some("Die Antwoord".into()),
        title: "ZAMA ZAMA".into(),
    };
    d.mirror.hints.insert(REL.into(), hints.clone());
    d.mirror.hints.insert(REC.into(), hints.clone());
    d.mirror.hints.insert(OTHER.into(), hints.clone());
    d.mirror.hints.insert(MISSING.into(), hints);
    d.mirror.tracklist = Some(zama_release_tracklist(second_ms));
    d.source.results.clear();
    let album = |upc| {
        vec![
            zama_track(&format!("{upc}-1"), upc, 1, "Stiek Uit", 204_000),
            zama_track(&format!("{upc}-2"), upc, 2, "UGLY BOY", 190_400),
        ]
    };
    d.source.results.insert(
        "Die Antwoord/ZAMA ZAMA".into(),
        album(ZAMA_UPC)[..1].to_vec(),
    );
    d.source.results.insert(ZAMA_UPC.into(), album(ZAMA_UPC));
    d.source
        .results
        .insert(ZAMA_UPC_DELUXE.into(), album(ZAMA_UPC_DELUXE));
    d
}

#[test]
fn a_release_with_no_isrcs_is_confirmed_by_the_whole_source_tracklist() {
    let job = matched(&zama(190_000), release(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));
    let State::Fetching { chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(chosen.recording_mbid, None);

    // A recording on such a release is the source track at its position.
    let mut d = zama(190_000);
    d.settings.fetch_full_album = false;
    let job = matched(
        &d,
        Target {
            kind: TargetKind::Recording,
            mbid: OTHER.into(),
        },
        0,
    );
    assert_eq!(fetching(&job), (FetchScope::Track, Some(REL)));
    let State::Fetching { chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(chosen.candidate.title, "UGLY BOY");
    assert_eq!(chosen.recording_mbid.as_deref(), Some(OTHER));
}

#[test]
fn a_tracklist_that_is_not_the_release_never_confirms_it() {
    // One length 3 s past the 2 s tolerance: not the same recording list.
    assert!(parked(&matched(&zama(193_400), release(), 0)));
    // No tracklist known for the release (it has ISRCs, or is cut short).
    let mut d = zama(190_000);
    d.mirror.tracklist = None;
    assert!(parked(&matched(&d, release(), 0)));
    // One track's barcode verdict never stands in for the tracklist of a release without ISRCs.
    let mut d = zama(193_400);
    d.mirror
        .barcodes
        .insert(format!("{ZAMA_UPC}-1"), album_on(REL));
    assert!(parked(&matched(&d, release(), 0)));
    // Albums the mirror knows by the barcode of another release of the group are not this release.
    let mut d = zama(190_000);
    for upc in [ZAMA_UPC, ZAMA_UPC_DELUXE] {
        d.mirror.other_editions.insert(format!("{upc}-1"));
    }
    assert!(parked(&matched(&d, release(), 0)));
    // The requested recording is not on the release the source album equals.
    let d = zama(190_000);
    let job = matched(
        &d,
        Target {
            kind: TargetKind::Recording,
            mbid: MISSING.into(),
        },
        0,
    );
    assert!(parked(&job));
}

#[test]
fn a_barcode_hit_is_looked_up_again_when_its_evidence_changes() {
    let mut d = deps(MatchOutcome::NeedsReview { reasons: vec![] });
    d.mirror.hints.get_mut(REL).unwrap().barcodes = vec![UPC.into()];
    d.source.results.clear();
    let mut rich = track("t1", 1);
    rich.upc = Some(Upc::parse(UPC).unwrap());
    let mut sparse = rich.clone();
    sparse.disc_number = None;
    d.source.results.insert(UPC.into(), vec![sparse, rich]);
    let key = format!("t1@{UPC}/1");
    d.mirror.outcomes.insert(key, album_on(REL));
    let job = matched(&d, release(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));
}

#[test]
fn the_source_is_searched_by_barcode_first_and_a_barcode_verdict_confirms_the_album() {
    // Real case: ZAMA ZAMA has no ISRC in the mirror; MusicBrainz and the
    // source agree on its barcode, which the mirror hints in the source's form.
    let mut d = zama(190_000);
    d.mirror.tracklist = None;
    d.mirror.hints.get_mut(REL).unwrap().barcodes = vec!["0193436474290".into()];
    let album = vec![
        zama_track("z-1", "0193436474290", 1, "Stiek Uit", 204_000),
        zama_track("z-2", "0193436474290", 2, "UGLY BOY", 190_400),
    ];
    d.source.results.insert("0193436474290".into(), album);
    // Nothing else is known: only the barcode verdict for the first track.
    d.mirror.barcodes.insert("z-1".into(), album_on(REL));
    let job = matched(&d, release(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));
    let first = d.source.searches.borrow()[0].clone();
    assert!(
        matches!(first, nntune_music_source::SearchQuery::Upc(_)),
        "{first:?}"
    );

    // A barcode the mirror does not confirm at that position and length is not a match.
    d.mirror.barcodes.clear();
    assert!(parked(&matched_again(&d)));
}

#[test]
fn an_album_under_another_editions_barcode_is_not_the_requested_edition() {
    // Real case: Clayman's 2000 original and 2020 remaster share ISRCs and the title
    // "Clayman", so the title key alone confirms the original as the remaster.
    let mut d = deps(MatchOutcome::NeedsReview { reasons: vec![] });
    d.mirror.hints.get_mut(REL).unwrap().barcodes = vec![UPC.into()];
    d.source.results.clear();
    let mut original = track("t1", 1);
    original.upc = Some(Upc::parse(UPC).unwrap());
    d.source.results.insert(UPC.into(), vec![original]);
    d.mirror.albums.insert("t1".into(), album_on(REL));
    let job = matched(&d, release(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));

    d.mirror.other_editions.insert("t1".into());
    let job = matched_again(&d);
    assert!(!matches!(job.state, State::Fetching { .. }), "{job:?}");
}

#[test]
fn an_album_the_text_search_found_is_confirmed_when_its_barcode_search_finds_nothing() {
    // Real case: ZAMA ZAMA's own barcode returns nothing from the source, yet the artist
    // and title search lists the album under it.
    let mut d = zama(190_000);
    d.mirror.hints.get_mut(REL).unwrap().barcodes = vec![ZAMA_UPC.into()];
    let album = vec![
        zama_track("z-1", ZAMA_UPC, 1, "Stiek Uit", 204_000),
        zama_track("z-2", ZAMA_UPC, 2, "UGLY BOY", 190_400),
    ];
    d.source.results.remove(ZAMA_UPC);
    d.source
        .results
        .insert("Die Antwoord/ZAMA ZAMA".into(), album);
    let job = matched(&d, release(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));

    // A bigger album the barcode search lists is not the release because ten of its tracks were walked.
    d.source.results.insert(
        ZAMA_UPC.into(),
        vec![
            zama_track("z-1", ZAMA_UPC, 1, "Stiek Uit", 204_000),
            zama_track("z-2", ZAMA_UPC, 2, "UGLY BOY", 190_400),
            zama_track("z-3", ZAMA_UPC, 3, "Extra", 100_000),
        ],
    );
    assert!(parked(&matched_again(&d)));
    d.source.results.remove(ZAMA_UPC);

    // Half the album is not the tracklist.
    d.source
        .results
        .get_mut("Die Antwoord/ZAMA ZAMA")
        .unwrap()
        .pop();
    assert!(parked(&matched_again(&d)));
}

#[test]
fn hits_by_another_artist_or_title_do_not_make_a_request_need_review() {
    // Real cases: "Frozen" by Andy Garfield finds other artists' "Frozen"; an interview
    // finds a song by the same artist with another title.
    let doubt = || MatchOutcome::NeedsReview {
        reasons: vec![
            ReviewReason::ArtistTitleAmbiguous,
            ReviewReason::IsrcAmbiguous,
        ],
    };
    let by_other = |target: Target| {
        let mut d = deps(doubt());
        let mut hit = track("t1", 1);
        hit.artist = "Someone Else".into();
        d.mirror.hints.get_mut(REL).unwrap().isrcs.clear();
        d.mirror.hints.get_mut(REC).unwrap().isrcs.clear();
        d.source.results.insert("Artist/Title".into(), vec![hit]);
        matched(&d, target, 0)
    };
    assert!(parked(&by_other(release())));
    assert!(parked(&by_other(recording())));

    // A hit by the target's own ISRC stays a doubt, however its names are spelled.
    let mut d = deps(doubt());
    let mut hit = track("t1", 1);
    hit.artist = "Someone Else".into();
    d.source.results.insert("GBAAA0000001".into(), vec![hit]);
    assert_eq!(
        why(&matched(&d, release(), 0)),
        ["artist_title_ambiguous", "isrc_ambiguous"]
    );

    let mut d = deps(doubt());
    let mut hit = track("t1", 1);
    hit.title = "Another Song".into();
    d.mirror.hints.get_mut(REC).unwrap().isrcs.clear();
    d.source.results.insert("Artist/Title".into(), vec![hit]);
    assert!(parked(&matched(&d, recording(), 0)));
    // Real case: Twilight by Elmer Bernstein finds his scores of other films.
    let mut d = deps(doubt());
    d.mirror.hints.get_mut(REL).unwrap().isrcs.clear();
    let mut hit = track("t1", 1);
    hit.album = Some("Cape Fear".into());
    d.source.results.insert("Artist/Title".into(), vec![hit]);
    assert!(parked(&matched(&d, release(), 0)));
    // An edition of the requested album is a real doubt.
    let mut d = deps(doubt());
    d.mirror.hints.get_mut(REL).unwrap().isrcs.clear();
    let mut hit = track("t1", 1);
    hit.album = Some("Title (Deluxe Edition)".into());
    d.source.results.insert("Artist/Title".into(), vec![hit]);
    assert_eq!(
        why(&matched(&d, release(), 0)),
        ["artist_title_ambiguous", "isrc_ambiguous"]
    );
    // The same title by the same artist is a real doubt.
    let job = matched(&deps(doubt()), recording(), 0);
    assert_eq!(why(&job), ["artist_title_ambiguous", "isrc_ambiguous"]);
}

fn matched_again(d: &Deps) -> FulfilmentJob {
    let job = d.store.job("r1").unwrap();
    block_on(match_target(d, job, 0)).unwrap()
}
