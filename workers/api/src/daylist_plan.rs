use std::collections::HashMap;

use crate::ledger::civil_from_days;

pub const HISTORY_DAYS: u64 = 90;
pub const HISTORY_CAP: usize = 5000;
pub const MIN_TRACKS: usize = 8;
pub const MAX_TRACKS: usize = 30;
pub const CANDIDATES: usize = 60;
pub const LOOKUP: usize = 200;
pub const PER_ARTIST: usize = 2;
pub const MAX_OFFSET_MINUTES: i32 = 840;

const DAY: i64 = 86_400;
const HALF_LIFE_DAYS: f64 = 30.0;
const SAME_SLOT_BOOST: f64 = 3.0;
const JITTER_SHARE: f64 = 0.15;
const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Morning,
    Afternoon,
    Evening,
    Night,
}

impl Part {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Morning => "morning",
            Self::Afternoon => "afternoon",
            Self::Evening => "evening",
            Self::Night => "night",
        }
    }

    const fn start_hour(self) -> i64 {
        match self {
            Self::Morning => 5,
            Self::Afternoon => 12,
            Self::Evening => 17,
            Self::Night => 22,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub part: Part,
    pub day: i64,
    pub start: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Play {
    pub track_id: String,
    pub mbid: String,
    pub recorded_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ranked {
    pub track_id: String,
    pub mbid: String,
    pub score: f64,
}

fn place(local: i64) -> (i64, Part) {
    let day = local.div_euclid(DAY);
    match local.rem_euclid(DAY) / 3600 {
        5..=11 => (day, Part::Morning),
        12..=16 => (day, Part::Afternoon),
        17..=21 => (day, Part::Evening),
        22..=23 => (day, Part::Night),
        _ => (day - 1, Part::Night),
    }
}

fn weekday(day: i64) -> usize {
    (day + 3).rem_euclid(7) as usize
}

fn weekend(day: i64) -> bool {
    weekday(day) >= 5
}

impl Slot {
    pub fn at(now: i64, offset_minutes: i32) -> Self {
        let shift = i64::from(offset_minutes) * 60;
        let (day, part) = place(now + shift);
        Self {
            part,
            day,
            start: day * DAY + part.start_hour() * 3600 - shift,
        }
    }

    pub fn key(&self) -> String {
        let (year, month, date) = civil_from_days(self.day);
        format!("{year:04}-{month:02}-{date:02}-{}", self.part.as_str())
    }

    pub fn title(&self) -> String {
        format!("{} {}", WEEKDAYS[weekday(self.day)], self.part.as_str())
    }
}

/// Whether `key` has the form of `Slot::key`: a date and a part of the day.
pub fn is_slot_key(key: &str) -> bool {
    key.split_at_checked(10).is_some_and(|(date, part)| {
        date.bytes().enumerate().all(|(at, b)| match at {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        }) && matches!(part, "-morning" | "-afternoon" | "-evening" | "-night")
    })
}

fn jitter(text: &str) -> f64 {
    let hash = text.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    f64::from(hash) / 4_294_967_296.0
}

pub fn rank(slot: &Slot, offset_minutes: i32, plays: &[Play]) -> Vec<Ranked> {
    let shift = i64::from(offset_minutes) * 60;
    let mut sums: HashMap<(&str, &str), f64> = HashMap::new();
    for play in plays.iter().filter(|p| p.recorded_at < slot.start) {
        let age_days = (slot.start - play.recorded_at) as f64 / DAY as f64;
        let (day, part) = place(play.recorded_at + shift);
        let same = part == slot.part && weekend(day) == weekend(slot.day);
        let weight =
            0.5_f64.powf(age_days / HALF_LIFE_DAYS) * if same { SAME_SLOT_BOOST } else { 1.0 };
        *sums.entry((&play.track_id, &play.mbid)).or_default() += weight;
    }
    let key = slot.key();
    let mut ranked: Vec<Ranked> = sums
        .into_iter()
        .map(|((track_id, mbid), sum)| Ranked {
            score: sum * (1.0 + JITTER_SHARE * jitter(&[&key, track_id].concat())),
            track_id: track_id.to_owned(),
            mbid: mbid.to_owned(),
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.track_id.cmp(&b.track_id))
    });
    let mut seen = std::collections::HashSet::new();
    ranked.retain(|r| seen.insert(r.mbid.clone()));
    ranked
}

pub fn keep(artists: &[String]) -> Vec<usize> {
    let mut taken: HashMap<&str, usize> = HashMap::new();
    let mut kept = Vec::new();
    for (index, artist) in artists.iter().enumerate() {
        let count = taken.entry(artist.as_str()).or_default();
        if *count < PER_ARTIST && kept.len() < MAX_TRACKS {
            *count += 1;
            kept.push(index);
        }
    }
    kept
}

pub fn subtitle(names: &[&str]) -> String {
    let mut distinct: Vec<&str> = Vec::new();
    for name in names {
        if !distinct.contains(name) {
            distinct.push(name);
        }
    }
    match distinct[..] {
        [] => String::new(),
        [a] => a.to_owned(),
        [a, b] => format!("{a} and {b}"),
        [a, b, ..] => format!("{a}, {b} and more"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WED: i64 = 1_796_774_400;

    fn at(day_offset: i64, hour: i64, minute: i64) -> i64 {
        WED + day_offset * DAY + hour * 3600 + minute * 60
    }

    fn play(track: &str, recorded_at: i64) -> Play {
        Play {
            track_id: track.into(),
            mbid: format!("rec-{track}"),
            recorded_at,
        }
    }

    #[test]
    fn the_day_is_four_parts_and_night_keeps_its_starting_date() {
        let wed = |hour, minute| Slot::at(at(0, hour, minute), 0);
        assert_eq!(wed(5, 0).key(), "2026-12-09-morning");
        assert_eq!(wed(11, 59).key(), "2026-12-09-morning");
        assert_eq!(wed(12, 0).key(), "2026-12-09-afternoon");
        assert_eq!(wed(16, 59).key(), "2026-12-09-afternoon");
        assert_eq!(wed(17, 0).key(), "2026-12-09-evening");
        assert_eq!(wed(21, 59).key(), "2026-12-09-evening");
        assert_eq!(wed(22, 0).key(), "2026-12-09-night");
        assert_eq!(wed(23, 59).key(), "2026-12-09-night");
        assert_eq!(wed(0, 0).key(), "2026-12-08-night");
        assert_eq!(wed(4, 59).key(), "2026-12-08-night");
        assert_eq!(wed(4, 59).title(), "Tuesday night");
        assert_eq!(wed(5, 0).title(), "Wednesday morning");
        assert_eq!(wed(5, 0).start, at(0, 5, 0));
        assert_eq!(wed(4, 59).start, at(-1, 22, 0));
    }

    #[test]
    fn the_offset_moves_the_local_clock_and_the_slot_start() {
        let now = at(0, 23, 0);
        let east = Slot::at(now, 840);
        assert_eq!(east.key(), "2026-12-10-afternoon");
        assert_eq!(east.start, at(1, 12, 0) - 840 * 60);
        let west = Slot::at(now, -840);
        assert_eq!(west.key(), "2026-12-09-morning");
        assert_eq!(west.start, at(0, 5, 0) + 840 * 60);
        for offset in [-840, -330, 0, 345, 840] {
            for minute in (0..3 * 24 * 60).step_by(17) {
                let now = at(0, 0, 0) + minute * 60;
                let slot = Slot::at(now, offset);
                assert!(
                    slot.start <= now && now - slot.start < 11 * 3600,
                    "{offset} {now}"
                );
                assert_eq!(Slot::at(slot.start, offset), slot);
                assert!(is_slot_key(&slot.key()));
                assert_ne!(Slot::at(slot.start - 1, offset), slot);
            }
        }
    }

    #[test]
    fn a_slot_is_stable_and_only_history_before_it_counts() {
        let slot = Slot::at(at(0, 8, 0), 0);
        let before: Vec<Play> = (0..40)
            .map(|n| play(&format!("t{n}"), slot.start - 3600 * (n + 1)))
            .collect();
        let first = rank(&slot, 0, &before);
        assert_eq!(first, rank(&slot, 0, &before));
        let mut with_new = before.clone();
        with_new.push(play("t0", slot.start));
        with_new.push(play("fresh", slot.start + 600));
        assert_eq!(first, rank(&slot, 0, &with_new));
        let next = Slot::at(at(0, 12, 0), 0);
        assert_eq!(rank(&next, 0, &before), rank(&next, 0, &before));
        assert_ne!(
            first.iter().map(|r| r.score.to_bits()).collect::<Vec<_>>(),
            rank(&next, 0, &before)
                .iter()
                .map(|r| r.score.to_bits())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn recent_and_same_slot_plays_weigh_more() {
        let slot = Slot::at(at(0, 8, 0), 0);
        let plays = [
            play("habit", at(-7, 8, 30)),
            play("recent", at(-1, 19, 0)),
            play("weekend", at(-4, 8, 30)),
            play("old", at(-80, 19, 0)),
        ];
        let order: Vec<_> = rank(&slot, 0, &plays)
            .into_iter()
            .map(|r| r.track_id)
            .collect();
        assert_eq!(order, ["habit", "recent", "weekend", "old"]);
    }

    #[test]
    fn one_recording_keeps_its_best_track_and_ties_break_by_id() {
        let slot = Slot::at(at(0, 8, 0), 0);
        let mut twin = play("b-old", at(-3, 19, 0));
        twin.mbid = "rec-a".into();
        let plays = [play("a", at(-1, 19, 0)), twin];
        let ranked = rank(&slot, 0, &plays);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].track_id, "a");
    }

    #[test]
    fn at_most_two_per_artist_and_thirty_in_all() {
        let artists: Vec<String> = ["a", "a", "a", "b", "a", "b", "c"]
            .map(String::from)
            .to_vec();
        assert_eq!(keep(&artists), [0, 1, 3, 5, 6]);
        let many: Vec<String> = (0..100).map(|n| format!("artist-{}", n / 2)).collect();
        assert_eq!(keep(&many).len(), MAX_TRACKS);
    }

    #[test]
    fn the_subtitle_names_two_artists() {
        assert_eq!(subtitle(&[]), "");
        assert_eq!(subtitle(&["A", "A"]), "A");
        assert_eq!(subtitle(&["A", "B", "A"]), "A and B");
        assert_eq!(subtitle(&["A", "B", "C"]), "A, B and more");
    }
}
