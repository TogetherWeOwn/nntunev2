//! Replay of synthetic ripper patterns and of real-member listening shapes
//! through the evaluator. The members are invented: no real data is used.

use super::*;

const HOME: u32 = 7922;
const CLOUD: u32 = 16509;
/// 2026-12-01 00:00 UTC.
const T0: u64 = 1_795_996_800_000;

/// Small deterministic generator so the replays never change between runs.
struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % bound.max(1)
    }
}

fn play(user: &str, track: &str, start_ms: u64, seconds: u32, asn: u32) -> PlaySample {
    PlaySample {
        user_id: user.into(),
        track_id: track.into(),
        first_at_ms: start_ms,
        seeks: 0,
        pauses: 0,
        asn: Some(asn),
        seconds,
        duration_ms: Some(seconds * 1000),
        album: None,
    }
}

fn patterns(samples: &[PlaySample], user: &str) -> Vec<&'static str> {
    evaluate(samples)
        .into_iter()
        .filter(|suspect| suspect.user_id == user)
        .flat_map(|suspect| suspect.findings.into_iter().map(|f| f.pattern))
        .collect()
}

/// `count` tracks played back to back from `start_ms`, each `seconds` long.
fn run(
    user: &str,
    label: &str,
    start_ms: u64,
    count: u64,
    seconds: u32,
    asn: u32,
) -> Vec<PlaySample> {
    (0..count)
        .map(|i| {
            play(
                user,
                &format!("{label}-{i}"),
                start_ms + i * u64::from(seconds) * 1000,
                seconds,
                asn,
            )
        })
        .collect()
}

#[test]
fn range_start_reads_the_first_byte_of_a_range() {
    assert_eq!(range_start(None), 0);
    assert_eq!(range_start(Some("bytes=0-")), 0);
    assert_eq!(range_start(Some("bytes=1048576-")), 1_048_576);
    assert_eq!(range_start(Some("bytes=500-999,2000-")), 500);
    assert_eq!(range_start(Some("bytes=-500")), 0);
    assert_eq!(range_start(Some("items=9-")), 0);
}

// ---- the six ripper patterns -------------------------------------------------

fn ripper_round_the_clock() -> Vec<PlaySample> {
    // 30 minutes of audio every hour for three days: 24 hours each day, 12 h of audio.
    (0..72)
        .map(|hour| play("r1", &format!("t{hour}"), T0 + hour * HOUR_MS, 1800, HOME))
        .collect()
}

fn ripper_all_day() -> Vec<PlaySample> {
    // 21 hours of back-to-back audio a day for three days, with a rest each night.
    (0..3)
        .flat_map(|day| run("r2", &format!("d{day}"), T0 + day * DAY_MS, 252, 300, HOME))
        .collect()
}

fn ripper_sequential_albums() -> Vec<PlaySample> {
    // Eight 10-track albums in a day, each track played whole and in order.
    let mut plays = Vec::new();
    let mut at = T0;
    for release in 0..8 {
        for track in 1..=10 {
            let mut sample = play("r3", &format!("a{release}-{track}"), at, 240, HOME);
            sample.album = Some(AlbumPosition {
                release_id: format!("release-{release}"),
                medium_no: 1,
                track_no: track,
                release_tracks: 10,
            });
            plays.push(sample);
            at += 240_000;
        }
    }
    plays
}

fn ripper_no_breaks() -> Vec<PlaySample> {
    // Six hours a day for seven days: every track once, nothing sought or paused.
    let mut rng = Rng(7);
    let mut plays = Vec::new();
    for day in 0..7 {
        let mut at = T0 + day * DAY_MS;
        let mut played = 0u64;
        while played < 6 * 3600 {
            let seconds = 150 + rng.below(240) as u32;
            plays.push(play(
                "r4",
                &format!("n{day}-{}", plays.len()),
                at,
                seconds,
                HOME,
            ));
            at += u64::from(seconds) * 1000;
            played += u64::from(seconds);
        }
    }
    plays
}

fn ripper_machine_regular() -> Vec<PlaySample> {
    // A track every 31 seconds, give or take a few milliseconds of timer noise.
    let mut rng = Rng(11);
    (0..130)
        .map(|i| {
            play(
                "r5",
                &format!("m{i}"),
                T0 + i * 31_000 + rng.below(9),
                30,
                HOME,
            )
        })
        .collect()
}

fn ripper_hosting_network() -> Vec<PlaySample> {
    (0..20)
        .map(|i| {
            let asn = if i < 15 { CLOUD } else { HOME };
            play("r6", &format!("h{i}"), T0 + i * 600_000, 200, asn)
        })
        .collect()
}

#[test]
fn flags_every_ripper_pattern_and_names_it() {
    let cases: [(&str, &str, Vec<PlaySample>); 6] = [
        ("r1", "round_the_clock", ripper_round_the_clock()),
        ("r2", "all_day", ripper_all_day()),
        ("r3", "sequential_albums", ripper_sequential_albums()),
        ("r4", "no_breaks", ripper_no_breaks()),
        ("r5", "machine_regular", ripper_machine_regular()),
        ("r6", "hosting_network", ripper_hosting_network()),
    ];
    for (user, pattern, samples) in &cases {
        let found = patterns(samples, user);
        assert!(
            found.contains(pattern),
            "{user} should show {pattern}, got {found:?}"
        );
    }
}

#[test]
fn all_six_patterns_in_one_window_are_each_attributed_to_their_member() {
    let mut samples = Vec::new();
    for fixture in [
        ripper_round_the_clock(),
        ripper_all_day(),
        ripper_sequential_albums(),
        ripper_no_breaks(),
        ripper_machine_regular(),
        ripper_hosting_network(),
    ] {
        samples.extend(fixture);
    }
    let suspects = evaluate(&samples);
    assert_eq!(suspects.len(), 6);
    // Strong suspects come first.
    let strong: Vec<bool> = suspects.iter().map(|s| s.strong).collect();
    assert!(
        strong.windows(2).all(|pair| pair[0] >= pair[1]),
        "{strong:?}"
    );
}

#[test]
fn a_single_hosting_network_pattern_is_weak_and_the_day_rules_are_strong() {
    let weak = evaluate(&ripper_hosting_network());
    assert_eq!(weak.len(), 1);
    assert!(!weak[0].strong);
    let strong = evaluate(&ripper_round_the_clock());
    assert_eq!(strong.len(), 1);
    assert!(strong[0].strong);
}

// ---- real-member listening, which must flag nothing -------------------------

fn commuter() -> Vec<PlaySample> {
    // Two 40-minute rides a day, a small set of favourites on repeat.
    let mut rng = Rng(3);
    let mut plays = Vec::new();
    for day in 0..7 {
        for ride in [8 * HOUR_MS, 17 * HOUR_MS] {
            let mut at = T0 + day * DAY_MS + ride + rng.below(600_000);
            for _ in 0..10 {
                let favourite = rng.below(15);
                let seconds = 170 + rng.below(100) as u32;
                let mut sample = play("m1", &format!("fav{favourite}"), at, seconds, HOME);
                sample.seeks = u32::from(rng.below(6) == 0);
                plays.push(sample);
                at += u64::from(seconds) * 1000 + rng.below(8_000);
            }
        }
    }
    plays
}

fn desk_listener() -> Vec<PlaySample> {
    // Eight working hours a day with pauses of minutes, skips, seeks and repeats.
    let mut rng = Rng(5);
    let mut plays = Vec::new();
    for day in 0..5 {
        let mut at = T0 + day * DAY_MS + 9 * HOUR_MS;
        let end = at + 8 * HOUR_MS;
        while at < end {
            let seconds = 60 + rng.below(280) as u32;
            let mut sample = play("m2", &format!("w{}", rng.below(120)), at, seconds, HOME);
            sample.seeks = rng.below(3) as u32;
            sample.pauses = u32::from(rng.below(5) == 0);
            plays.push(sample);
            at += u64::from(seconds) * 1000;
            if rng.below(4) == 0 {
                at += 60_000 + rng.below(1_200_000);
            }
        }
    }
    plays
}

fn album_listener() -> Vec<PlaySample> {
    // One whole album every evening, in order, and nothing else.
    let mut plays = Vec::new();
    for day in 0..7 {
        let mut at = T0 + day * DAY_MS + 20 * HOUR_MS;
        for track in 1..=10 {
            let mut sample = play("m3", &format!("e{day}-{track}"), at, 230, HOME);
            sample.album = Some(AlbumPosition {
                release_id: format!("evening-{day}"),
                medium_no: 1,
                track_no: track,
                release_tracks: 10,
            });
            plays.push(sample);
            at += 230_000;
        }
    }
    plays
}

fn sleeper() -> Vec<PlaySample> {
    // A playlist all night (8 h) plus a few hours in the evening, every day.
    let mut rng = Rng(9);
    let mut plays = Vec::new();
    for day in 0..7 {
        for (offset, hours) in [(22 * HOUR_MS, 8u64), (HOUR_MS * 19, 2)] {
            let mut at = T0 + day * DAY_MS + offset;
            let end = at + hours * HOUR_MS;
            while at < end {
                let seconds = 180 + rng.below(120) as u32;
                plays.push(play(
                    "m4",
                    &format!("s{}", rng.below(300)),
                    at,
                    seconds,
                    HOME,
                ));
                at += u64::from(seconds) * 1000 + rng.below(30_000);
            }
        }
    }
    plays
}

fn weekend_binger() -> Vec<PlaySample> {
    // Fourteen hours on each of two days with breaks, from a consumer VPN network.
    let mut rng = Rng(13);
    let mut plays = Vec::new();
    for day in [5u64, 6] {
        let mut at = T0 + day * DAY_MS + 8 * HOUR_MS;
        let end = at + 14 * HOUR_MS;
        while at < end {
            let seconds = 120 + rng.below(240) as u32;
            plays.push(play(
                "m5",
                &format!("b{day}-{}", plays.len()),
                at,
                seconds,
                9009,
            ));
            at += u64::from(seconds) * 1000;
            if rng.below(6) == 0 {
                at += 120_000 + rng.below(900_000);
            }
        }
    }
    plays
}

#[test]
fn real_member_listening_flags_nothing() {
    let members = [
        commuter(),
        desk_listener(),
        album_listener(),
        sleeper(),
        weekend_binger(),
    ];
    for (index, samples) in members.iter().enumerate() {
        let user = &samples[0].user_id;
        let found = patterns(samples, user);
        assert!(
            found.is_empty(),
            "member {index} ({user}) was flagged for {found:?}"
        );
    }
    let everyone: Vec<PlaySample> = members.into_iter().flatten().collect();
    assert!(evaluate(&everyone).is_empty());
}

#[test]
fn a_seek_or_a_repeat_clears_the_no_breaks_pattern() {
    let mut sought = ripper_no_breaks();
    sought[10].seeks = 1;
    assert!(!patterns(&sought, "r4").contains(&"no_breaks"));
    let mut repeated = ripper_no_breaks();
    let first = repeated[0].track_id.clone();
    repeated[20].track_id = first;
    assert!(!patterns(&repeated, "r4").contains(&"no_breaks"));
}

#[test]
fn a_pause_clears_the_no_breaks_pattern() {
    let mut paused = ripper_no_breaks();
    paused[30].pauses = 1;
    assert!(!patterns(&paused, "r4").contains(&"no_breaks"));
}

#[test]
fn an_album_played_out_of_order_or_part_way_is_not_counted() {
    let mut shuffled = ripper_sequential_albums();
    // Swap two tracks of every album so none plays in release order.
    for release in 0..8 {
        shuffled.swap(release * 10 + 2, release * 10 + 3);
        let (a, b) = (
            shuffled[release * 10 + 2].first_at_ms,
            shuffled[release * 10 + 3].first_at_ms,
        );
        shuffled[release * 10 + 2].first_at_ms = b;
        shuffled[release * 10 + 3].first_at_ms = a;
    }
    assert!(!patterns(&shuffled, "r3").contains(&"sequential_albums"));
    let mut skipped = ripper_sequential_albums();
    for play in skipped
        .iter_mut()
        .filter(|play| play.track_id.ends_with("-5"))
    {
        play.seconds = 60;
    }
    assert!(!patterns(&skipped, "r3").contains(&"sequential_albums"));
}

#[test]
fn hosting_share_needs_enough_plays_and_half_of_them() {
    let few: Vec<PlaySample> = (0..5)
        .map(|i| play("v", &format!("t{i}"), T0 + i * 400_000, 200, CLOUD))
        .collect();
    assert!(patterns(&few, "v").is_empty());
    let mixed: Vec<PlaySample> = (0..20)
        .map(|i| {
            let asn = if i < 9 { CLOUD } else { HOME };
            play("v", &format!("t{i}"), T0 + i * 400_000, 200, asn)
        })
        .collect();
    assert!(patterns(&mixed, "v").is_empty());
}

#[test]
fn two_listening_patterns_at_once_is_strong() {
    // Twelve whole albums back to back at an even pace: albums and timing.
    let mut samples = Vec::new();
    let mut at = T0;
    for release in 0..12 {
        for track in 1..=10 {
            let mut sample = play("r7", &format!("b{release}-{track}"), at, 240, HOME);
            sample.album = Some(AlbumPosition {
                release_id: format!("release-{release}"),
                medium_no: 1,
                track_no: track,
                release_tracks: 10,
            });
            samples.push(sample);
            at += 240_000;
        }
    }
    let suspects = evaluate(&samples);
    assert_eq!(suspects.len(), 1);
    assert!(suspects[0].strong);
    assert_eq!(suspects[0].findings.len(), 2);
}

#[test]
fn a_hosting_network_adds_no_strength() {
    let mut samples = ripper_machine_regular();
    for sample in &mut samples {
        sample.asn = Some(CLOUD);
    }
    let suspects = evaluate(&samples);
    assert_eq!(suspects.len(), 1);
    assert!(!suspects[0].strong);
    assert_eq!(suspects[0].findings.len(), 2);
}

#[test]
fn even_spacing_is_judged_per_run() {
    // Two short evenly spaced runs a day apart are not one 100-start run.
    let mut samples = Vec::new();
    for run in 0..2 {
        for n in 0..60 {
            samples.push(play(
                "r8",
                &format!("c{run}-{n}"),
                T0 + run * DAY_MS + n * 240_000,
                240,
                HOME,
            ));
        }
    }
    assert!(evaluate(&samples).is_empty());
}
