//! `GET /v1/me/mixes`: Daily Mix 1-6, Discover, Release Radar, On Repeat,
//! Repeat Rewind and Time Capsule, computed on read from one member's own
//! history, likes and taste marks and the MusicBrainz mirror.
//!
//! The whole catalogue is never read. The store gathers at most
//! [`MAX_CANDIDATES`] [`Candidates`] (what the member played or liked, and
//! songs of the artists they favour, so "new" songs are deep cuts and unheard
//! songs by artists they know), the handler asks which of those are playable,
//! and [`build`] splits them into `tracks` and `missing`.
//!
//! The ranking is pure: [`build`] takes [`Candidates`], the playable subset
//! and a clock value and returns the same answer for the same member, UTC day and history, with no
//! randomness and no I/O. The member id only seeds a hash and never reaches
//! the output. Every iteration that feeds a float sum or a tie-break walks a
//! sorted list, because `HashMap` order differs between runs.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

pub const MIN_TRACKS: usize = 8;
pub const MAX_TRACKS: usize = 50;
pub const MAX_MISSING: usize = 10;
/// Fewer completed plays than this, and no likes, is "no history".
const MIN_PLAYS: u32 = 10;
const DAILY_MIXES: usize = 6;
const DAY: u64 = 86_400;
const REWIND_GAP: u64 = 60 * DAY;
const REWIND_MIN_PLAYS: u32 = 2;
/// Artists whose songs the store adds as candidates for `missing` and the radar.
const WANTED_ARTISTS: usize = 30;
/// "Various Artists" and "[unknown]": credits, not artists. Compilations make
/// them a member's top "artist", and their hundreds of thousands of releases
/// would crowd out real ones.
const PLACEHOLDER_ARTISTS: [&str; 2] = [
    crate::catalogue::VARIOUS_ARTISTS_MBID,
    "125ec42a-7229-4250-afc5-e057484327fe",
];
/// Candidate recordings of each wanted artist from their earliest albums, and
/// from their releases since last year.
pub const EARLY_PER_ARTIST: usize = 20;
pub const RECENT_PER_ARTIST: usize = 20;
const PER_ARTIST: usize = EARLY_PER_ARTIST + RECENT_PER_ARTIST;
/// Most played recordings kept as candidates, by play weight.
const MAX_PLAYED: usize = 1_500;
/// Liked recordings kept as candidates, newest like first.
const MAX_LOVED: usize = 300;
/// The most recordings one request asks the playable lookup about.
pub const MAX_CANDIDATES: usize = 3_000;
const _: () = assert!(MAX_PLAYED + MAX_LOVED + WANTED_ARTISTS * PER_ARTIST <= MAX_CANDIDATES);

/// One recording with the mirror facts a mix needs. `country` is its artist's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Song {
    pub mbid: String,
    pub title: String,
    pub artist_mbid: Option<String>,
    pub artist: Option<String>,
    pub country: Option<String>,
    pub release_mbid: Option<String>,
    pub release: Option<String>,
    pub year: Option<i16>,
    pub duration_ms: Option<i32>,
    pub medium_no: Option<i16>,
    pub track_no: Option<i16>,
}

/// What the member's completed and skipped plays say about one recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listen {
    pub mbid: String,
    pub plays: u32,
    pub skips: u32,
    /// Unix seconds of the newest completed or skipped play.
    pub last: u64,
    /// Completed plays in the last 30 days.
    pub recent: u32,
}

/// A like or a taste mark. Track targets are a recording MBID or a published
/// track id; release targets are a release MBID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    LoveTrack(String),
    LoveRelease(String),
    BlockTrack(String),
    BlockRelease(String),
    /// An artist the member asked not to hear (`/v1/me/hidden`).
    BlockArtist(String),
}

/// Recording MBID to the track id browser play opens, for the playable candidates.
pub type Playable = HashMap<String, String>;

/// Everything a request reads before it knows what is playable.
#[derive(Debug, Clone, Default)]
pub struct Candidates {
    /// The member's plays; all of them, not only the candidates'.
    pub history: Vec<Listen>,
    /// Likes and blocks, tracks already resolved to recording MBIDs.
    pub marks: Vec<Mark>,
    /// Artist MBIDs the web app holds as saved artists; never stored.
    pub follow: Vec<String>,
    /// Mirror facts for the candidate recordings, best first, no repeats, at
    /// most [`MAX_CANDIDATES`].
    songs: Vec<Song>,
}

impl Candidates {
    pub fn new(history: Vec<Listen>, marks: Vec<Mark>, follow: Vec<String>) -> Self {
        Self {
            history,
            marks,
            follow,
            songs: Vec::new(),
        }
    }

    /// Appends songs not already held, until [`MAX_CANDIDATES`].
    pub fn add_songs(&mut self, songs: impl IntoIterator<Item = Song>) {
        let mut held: HashSet<String> = self.songs.iter().map(|s| s.mbid.clone()).collect();
        for song in songs {
            if self.songs.len() >= MAX_CANDIDATES {
                break;
            }
            if held.insert(song.mbid.clone()) {
                self.songs.push(song);
            }
        }
    }

    /// The recordings to ask the playable lookup about.
    pub fn recordings(&self) -> Vec<&str> {
        self.songs.iter().map(|s| s.mbid.as_str()).collect()
    }
}

/// The recordings whose mirror facts the first read fetches: the most played
/// (by weight), then the liked, without repeats.
pub fn known_recordings(history: &[Listen], marks: &[Mark]) -> Vec<String> {
    let mut played: Vec<&Listen> = history.iter().collect();
    let weight = |l: &Listen| f64::from(l.plays) - 0.5 * f64::from(l.skips);
    played.sort_by(|a, b| weight(b).total_cmp(&weight(a)).then(a.mbid.cmp(&b.mbid)));
    let loved = marks
        .iter()
        .filter_map(|m| match m {
            Mark::LoveTrack(mbid) => Some(mbid),
            _ => None,
        })
        .take(MAX_LOVED);
    let mut seen = HashSet::new();
    played
        .into_iter()
        .take(MAX_PLAYED)
        .map(|l| &l.mbid)
        .chain(loved)
        .filter(|mbid| seen.insert(*mbid))
        .cloned()
        .collect()
}

#[derive(Debug, Serialize)]
pub struct Track {
    mbid: String,
    title: String,
    artist: Option<String>,
    artist_mbid: Option<String>,
    release_mbid: Option<String>,
    release: Option<String>,
    year: Option<i16>,
    duration_ms: Option<i32>,
    medium_no: Option<i16>,
    track_no: Option<i16>,
    art_url: Option<String>,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    track_id: Option<String>,
}

impl Track {
    fn new(song: &Song, track_id: Option<&String>) -> Self {
        Self {
            mbid: song.mbid.clone(),
            title: song.title.clone(),
            artist: song.artist.clone(),
            artist_mbid: song.artist_mbid.clone(),
            release_mbid: song.release_mbid.clone(),
            release: song.release.clone(),
            year: song.year,
            duration_ms: song.duration_ms,
            medium_no: song.medium_no,
            track_no: song.track_no,
            art_url: song
                .release_mbid
                .as_deref()
                .and_then(crate::catalogue::release_art_path),
            available: track_id.is_some(),
            track_id: track_id.cloned(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Mix {
    id: String,
    kind: &'static str,
    title: String,
    subtitle: String,
    tracks: Vec<Track>,
    missing: Vec<Track>,
}

#[derive(Debug, Serialize)]
pub struct Mixes {
    pub generated_for: String,
    pub week: String,
    pub mixes: Vec<Mix>,
    pub reason: Option<&'static str>,
}

impl Mixes {
    /// Nothing to show: signed-in but no playable catalogue to draw from.
    pub fn empty(now: u64) -> Self {
        let (generated_for, week, _) = calendar(now);
        Self {
            generated_for,
            week,
            mixes: Vec::new(),
            reason: None,
        }
    }
}

/// The first year `build` counts as a recent release at this time.
pub fn recent_year(now: u64) -> i16 {
    i16::try_from(calendar(now).2 - 1).unwrap_or(0)
}

/// The artists whose other songs join the candidates, best first. Reads only
/// the history, marks, follows and the facts of the known recordings.
pub fn wanted_artists(candidates: &Candidates) -> Vec<String> {
    let nothing_playable = Playable::new();
    let view = View::new(candidates, &nothing_playable, 0);
    let mut artists: Vec<_> = view.affinity.iter().collect();
    artists.sort_by(|a, b| b.1.total_cmp(a.1).then(a.0.cmp(b.0)));
    artists
        .into_iter()
        .take(WANTED_ARTISTS)
        .map(|(artist, _)| (*artist).to_owned())
        .collect()
}

pub fn build(user_id: &str, now: u64, candidates: &Candidates, playable: &Playable) -> Mixes {
    let (generated_for, week, year) = calendar(now);
    let view = View::new(candidates, playable, now);
    let plays: u32 = candidates.history.iter().map(|l| l.plays).sum();
    let has_like = candidates
        .marks
        .iter()
        .any(|m| matches!(m, Mark::LoveTrack(_) | Mark::LoveRelease(_)));
    if plays < MIN_PLAYS && !has_like {
        return Mixes {
            generated_for,
            week,
            mixes: Vec::new(),
            reason: Some("no_history"),
        };
    }
    let day_seed = hash64(&[user_id, &generated_for]);
    let week_seed = hash64(&[user_id, &week]);
    let mut mixes = view.daily(day_seed);
    mixes.extend(view.discover(week_seed));
    mixes.extend(view.release_radar(week_seed, year));
    mixes.extend(view.on_repeat());
    mixes.extend(view.repeat_rewind());
    mixes.extend(view.time_capsule(day_seed, year));
    Mixes {
        generated_for,
        week,
        mixes,
        reason: None,
    }
}

/// The member's taste, summarised once per request.
struct View<'a> {
    candidates: &'a Candidates,
    playable: &'a Playable,
    now: u64,
    /// Every candidate recording, sorted by MBID.
    songs: Vec<&'a Song>,
    /// Playable and not blocked, sorted by MBID.
    catalog: Vec<&'a Song>,
    listens: HashMap<&'a str, &'a Listen>,
    loved: HashSet<&'a str>,
    blocked: HashSet<&'a str>,
    blocked_releases: HashSet<&'a str>,
    blocked_artists: HashSet<&'a str>,
    /// Play weight per recording: completions minus half the skips, plus a like.
    weight: HashMap<&'a str, f64>,
    /// Artist MBID to affinity: weight of their songs, plus likes and follows.
    affinity: HashMap<&'a str, f64>,
    /// Taste keys (see [`taste_keys`]) to their share of the member's listening.
    profile: HashMap<String, f64>,
    /// Artists the member loves: followed, or with a liked song or release.
    loved_artists: HashSet<&'a str>,
}

impl<'a> View<'a> {
    fn new(candidates: &'a Candidates, playable: &'a Playable, now: u64) -> Self {
        let (mut loved, mut blocked) = (HashSet::new(), HashSet::new());
        let (mut loved_releases, mut blocked_releases) = (HashSet::new(), HashSet::new());
        let mut blocked_artists = HashSet::new();
        for mark in &candidates.marks {
            match mark {
                Mark::LoveTrack(t) => loved.insert(t.as_str()),
                Mark::BlockTrack(t) => blocked.insert(t.as_str()),
                Mark::LoveRelease(r) => loved_releases.insert(r.as_str()),
                Mark::BlockRelease(r) => blocked_releases.insert(r.as_str()),
                Mark::BlockArtist(a) => blocked_artists.insert(a.as_str()),
            };
        }
        let mut songs: Vec<&Song> = candidates.songs.iter().collect();
        songs.sort_by(|a, b| a.mbid.cmp(&b.mbid));
        let is_blocked = |s: &Song| is_blocked(&blocked, &blocked_releases, &blocked_artists, s);
        let catalog = songs
            .iter()
            .copied()
            .filter(|s| playable.contains_key(&s.mbid) && !is_blocked(s))
            .collect();
        let mut history: Vec<&Listen> = candidates.history.iter().collect();
        history.sort_by(|a, b| a.mbid.cmp(&b.mbid));
        let known: HashMap<&str, &Song> = songs.iter().map(|s| (s.mbid.as_str(), *s)).collect();
        let hidden = |mbid: &str| known.get(mbid).is_some_and(|s| is_blocked(s));
        let mut weight: HashMap<&str, f64> = HashMap::new();
        for l in history.iter().filter(|l| !hidden(&l.mbid)) {
            let w = (f64::from(l.plays) - 0.5 * f64::from(l.skips)).max(0.0);
            weight.insert(l.mbid.as_str(), w);
        }
        for mbid in loved.iter().filter(|m| !hidden(m)) {
            *weight.entry(mbid).or_default() += 3.0;
        }
        let mut loved_artists: HashSet<&str> = candidates
            .follow
            .iter()
            .map(String::as_str)
            .filter(|a| !PLACEHOLDER_ARTISTS.contains(a) && !blocked_artists.contains(a))
            .collect();
        let mut affinity: HashMap<&str, f64> = HashMap::new();
        for a in &loved_artists {
            *affinity.entry(a).or_default() += 3.0;
        }
        for song in &songs {
            let Some(artist) = song.artist_mbid.as_deref() else {
                continue;
            };
            if is_blocked(song) || PLACEHOLDER_ARTISTS.contains(&artist) {
                continue;
            }
            let on_loved_release = song
                .release_mbid
                .as_deref()
                .is_some_and(|r| loved_releases.contains(r));
            if loved.contains(song.mbid.as_str()) || on_loved_release {
                loved_artists.insert(artist);
            }
            if on_loved_release {
                affinity.entry(artist).or_default();
            }
            if let Some(w) = weight.get(song.mbid.as_str()).filter(|w| **w > 0.0) {
                *affinity.entry(artist).or_default() += w;
            }
        }
        let mut profile: HashMap<String, f64> = HashMap::new();
        let mut total = 0.0;
        for song in &songs {
            let w = weight.get(song.mbid.as_str()).copied().unwrap_or(0.0);
            if w > 0.0 && !is_blocked(song) {
                total += w;
                for key in taste_keys(song) {
                    *profile.entry(key).or_default() += w;
                }
            }
        }
        if total > 0.0 {
            profile.values_mut().for_each(|v| *v /= total);
        }
        Self {
            candidates,
            playable,
            now,
            songs,
            catalog,
            listens: history.into_iter().map(|l| (l.mbid.as_str(), l)).collect(),
            loved,
            blocked,
            blocked_releases,
            blocked_artists,
            weight,
            affinity,
            profile,
            loved_artists,
        }
    }

    fn w(&self, song: &Song) -> f64 {
        self.weight.get(song.mbid.as_str()).copied().unwrap_or(0.0)
    }

    fn heard(&self, song: &Song) -> bool {
        self.listens.contains_key(song.mbid.as_str())
    }

    fn artist_of(song: &Song) -> &str {
        song.artist_mbid.as_deref().unwrap_or(&song.mbid)
    }

    fn affinity_of(&self, song: &Song) -> f64 {
        song.artist_mbid
            .as_deref()
            .and_then(|a| self.affinity.get(a))
            .copied()
            .unwrap_or(0.0)
    }

    /// Candidates that cannot be played yet, never blocked, never heard, best
    /// first (the store's order, not the MBID order of `songs`).
    fn unavailable(&self) -> impl Iterator<Item = &Song> {
        self.candidates
            .songs
            .iter()
            .filter(|s| !self.hides(s) && !self.heard(s) && !self.playable.contains_key(&s.mbid))
    }

    /// The member blocked this song, its release or its artist.
    fn hides(&self, song: &Song) -> bool {
        is_blocked(
            &self.blocked,
            &self.blocked_releases,
            &self.blocked_artists,
            song,
        )
    }

    fn mix(
        &self,
        id: String,
        kind: &'static str,
        title: &str,
        subtitle: String,
        tracks: Vec<&Song>,
        missing: Vec<&Song>,
    ) -> Option<Mix> {
        let (mut seen, mut keys) = (HashSet::new(), HashSet::new());
        let tracks: Vec<_> = tracks
            .into_iter()
            .filter(|s| seen.insert(s.mbid.as_str()) && keys.insert(song_key(s)))
            .take(MAX_TRACKS)
            .collect();
        if tracks.len() < MIN_TRACKS {
            return None;
        }
        let missing = missing
            .into_iter()
            .filter(|s| seen.insert(s.mbid.as_str()) && keys.insert(song_key(s)))
            .take(MAX_MISSING)
            .map(|s| Track::new(s, None))
            .collect();
        Some(Mix {
            id,
            kind,
            title: title.to_owned(),
            subtitle,
            tracks: tracks
                .into_iter()
                .map(|s| Track::new(s, self.playable.get(&s.mbid)))
                .collect(),
            missing,
        })
    }

    /// Playable songs the member played in the last 30 days, the most and
    /// freshest first.
    fn on_repeat(&self) -> Option<Mix> {
        let mut found: Vec<(f64, &Song)> = self
            .catalog
            .iter()
            .filter_map(|s| {
                let l = self.listens.get(s.mbid.as_str()).filter(|l| l.recent > 0)?;
                let days = self.now.saturating_sub(l.last) / DAY;
                Some((f64::from(l.recent) * 0.95_f64.powi(days as i32), *s))
            })
            .collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.mbid.cmp(&b.1.mbid)));
        self.mix(
            "on-repeat".into(),
            "on_repeat",
            "On Repeat",
            "The songs you have on repeat".into(),
            found.into_iter().map(|(_, s)| s).collect(),
            Vec::new(),
        )
    }

    /// Songs played at least twice, none for 60 days, the most played first.
    fn repeat_rewind(&self) -> Option<Mix> {
        let mut found: Vec<(u32, &Song)> = self
            .catalog
            .iter()
            .filter_map(|s| {
                let l = self.listens.get(s.mbid.as_str())?;
                (l.plays >= REWIND_MIN_PLAYS && l.last + REWIND_GAP < self.now)
                    .then_some((l.plays, *s))
            })
            .collect();
        found.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.mbid.cmp(&b.1.mbid)));
        self.mix(
            "repeat-rewind".into(),
            "repeat_rewind",
            "Repeat Rewind",
            "Songs you used to play a lot".into(),
            found.into_iter().map(|(_, s)| s).collect(),
            Vec::new(),
        )
    }

    /// The decade of the member's most played songs, before this one: liked
    /// and played songs first, then the rest of what we can play from it.
    fn time_capsule(&self, seed: u64, year: i32) -> Option<Mix> {
        let this_decade = year / 10 * 10;
        let mut played: Vec<(f64, &Song)> = self
            .songs
            .iter()
            .filter(|s| self.w(s) > 0.0 && s.year.is_some())
            .map(|s| (self.w(s), *s))
            .collect();
        played.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.mbid.cmp(&b.1.mbid)));
        let mut by_decade: BTreeMap<i32, f64> = BTreeMap::new();
        for (w, s) in played.iter().take(100) {
            *by_decade.entry(decade(s)).or_default() += w;
        }
        let (&best, _) = by_decade
            .iter()
            .filter(|(d, _)| **d < this_decade)
            .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0)))?;
        let of_decade = |s: &&Song| s.year.is_some() && decade(s) == best;
        let tier = |s: &Song| match (self.loved.contains(s.mbid.as_str()), self.w(s) > 0.0) {
            (true, true) => 0,
            (_, true) => 1,
            _ => 2,
        };
        let mut keyed: Vec<_> = self
            .catalog
            .iter()
            .copied()
            .filter(of_decade)
            .map(|s| {
                let rank = (self.affinity_of(s), self.w(s), jitter(seed, &s.mbid));
                (tier(s), rank, s)
            })
            .collect();
        keyed.sort_by(|(ta, a, sa), (tb, b, sb)| {
            ta.cmp(tb)
                .then_with(|| match ta {
                    2 => b.0.total_cmp(&a.0).then(a.2.total_cmp(&b.2)),
                    _ => b.1.total_cmp(&a.1),
                })
                .then(sa.mbid.cmp(&sb.mbid))
        });
        let tracks = diverse(keyed.into_iter().map(|(_, _, s)| s), 4, MAX_TRACKS);
        let missing = diverse(self.unavailable().filter(of_decade), 3, MAX_MISSING);
        self.mix(
            "time-capsule".into(),
            "time_capsule",
            "Time Capsule",
            format!("Songs from the {best}s"),
            tracks,
            missing,
        )
    }

    /// Playable songs the member never played, ranked by how well their
    /// country and decade fit the member's listening and how much their artist
    /// is loved.
    fn discover<'s>(&'s self, seed: u64) -> Option<Mix> {
        let top = self.affinity.values().copied().fold(0.0, f64::max).max(1.0);
        let score = |s: &Song| {
            let fit: f64 = taste_keys(s)
                .iter()
                .map(|k| self.profile.get(k).copied().unwrap_or(0.0))
                .sum();
            let loved = if s
                .artist_mbid
                .as_deref()
                .is_some_and(|a| self.loved_artists.contains(a))
            {
                1.0
            } else {
                0.0
            };
            fit + 2.0 * self.affinity_of(s) / top + loved + 0.5 * jitter(seed, &s.mbid)
        };
        let rank = |songs: Vec<&'s Song>| {
            let mut scored: Vec<_> = songs.into_iter().map(|s| (score(s), s)).collect();
            scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.mbid.cmp(&b.1.mbid)));
            scored.into_iter().map(|(_, s)| s)
        };
        let tracks = diverse(
            rank(
                self.catalog
                    .iter()
                    .copied()
                    .filter(|s| !self.heard(s))
                    .collect(),
            ),
            3,
            MAX_TRACKS,
        );
        let missing = diverse(rank(self.unavailable().collect()), 3, MAX_MISSING);
        self.mix(
            "discover".into(),
            "discover",
            "Discover",
            "Songs you have not heard, picked for you".into(),
            tracks,
            missing,
        )
    }

    /// Recent releases (this year or last) by artists the member follows, likes
    /// or plays most, newest first. Dates carry only a year until the mirror
    /// has full release dates.
    fn release_radar<'s>(&'s self, seed: u64, year: i32) -> Option<Mix> {
        let mut closest: Vec<_> = self.affinity.iter().filter(|(_, a)| **a >= 2.0).collect();
        closest.sort_by(|a, b| b.1.total_cmp(a.1).then(a.0.cmp(b.0)));
        let artists: HashSet<&str> = self
            .loved_artists
            .iter()
            .copied()
            .chain(closest.into_iter().take(20).map(|(a, _)| *a))
            .collect();
        let fresh = |s: &&Song| {
            s.year.is_some_and(|y| i32::from(y) >= year - 1)
                && s.artist_mbid
                    .as_deref()
                    .is_some_and(|a| artists.contains(a))
        };
        let rank = |songs: Vec<&'s Song>| {
            let mut keyed: Vec<_> = songs
                .into_iter()
                .map(|s| (self.affinity_of(s), jitter(seed, &s.mbid), s))
                .collect();
            keyed.sort_by(|(aa, ja, a), (ab, jb, b)| {
                b.year
                    .cmp(&a.year)
                    .then(ab.total_cmp(aa))
                    .then(ja.total_cmp(jb))
                    .then(a.mbid.cmp(&b.mbid))
            });
            per_release(keyed.into_iter().map(|(_, _, s)| s).collect(), 3)
        };
        let tracks = rank(self.catalog.iter().copied().filter(fresh).collect());
        let missing = rank(self.unavailable().filter(fresh).collect());
        self.mix(
            "release-radar".into(),
            "release_radar",
            "Release Radar",
            "New music from artists you follow and love".into(),
            tracks,
            missing.into_iter().take(MAX_MISSING).collect(),
        )
    }

    /// Up to six mixes, one per group of the member's top artists. A group is
    /// the decade their songs come from and their country; a lone big group is
    /// split by rank. Each mix alternates songs the member knows with new ones
    /// by the same or a neighbouring artist, reshuffled each day.
    fn daily(&self, seed: u64) -> Vec<Mix> {
        let mut ranked: Vec<(&str, f64)> = self
            .affinity
            .iter()
            .filter(|(_, a)| **a > 0.0)
            .map(|(a, w)| (*a, *w))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        ranked.truncate(WANTED_ARTISTS);
        let mut decades: HashMap<&str, BTreeMap<i32, f64>> = HashMap::new();
        let mut country: HashMap<&str, &str> = HashMap::new();
        let mut names: HashMap<&str, &str> = HashMap::new();
        for s in &self.songs {
            let Some(a) = s.artist_mbid.as_deref() else {
                continue;
            };
            if let Some(name) = s.artist.as_deref().filter(|_| !self.hides(s)) {
                names.entry(a).or_insert(name);
            }
            if let Some(c) = s.country.as_deref() {
                country.entry(a).or_insert(c);
            }
            if s.year.is_some() {
                *decades.entry(a).or_default().entry(decade(s)).or_default() += self.w(s) + 0.01;
            }
        }
        let key_of = |a: &str| -> (i32, &str) {
            let d = decades
                .get(a)
                .and_then(|d| {
                    d.iter()
                        .max_by(|x, y| x.1.total_cmp(y.1).then(y.0.cmp(x.0)))
                })
                .map_or(0, |(d, _)| *d);
            (d, country.get(a).copied().unwrap_or(""))
        };
        let mut groups: BTreeMap<(i32, &str), Vec<(&str, f64)>> = BTreeMap::new();
        for (a, w) in &ranked {
            groups.entry(key_of(a)).or_default().push((a, *w));
        }
        let mut groups: Vec<Vec<(&str, f64)>> = groups.into_values().collect();
        let sum = |g: &Vec<(&str, f64)>| g.iter().map(|a| a.1).sum::<f64>();
        let order = |g: &mut Vec<Vec<(&str, f64)>>| {
            g.sort_by(|a, b| sum(b).total_cmp(&sum(a)).then(a[0].0.cmp(b[0].0)));
        };
        while groups.len() < DAILY_MIXES {
            let Some(big) = groups
                .iter()
                .enumerate()
                .max_by_key(|(i, g)| (g.len(), usize::MAX - i))
            else {
                break;
            };
            let big = big.0;
            if groups[big].len() < 4 {
                break;
            }
            let all = std::mem::take(&mut groups[big]);
            let (keep, moved): (Vec<_>, Vec<_>) =
                all.into_iter().enumerate().partition(|(i, _)| i % 2 == 0);
            groups[big] = keep.into_iter().map(|(_, a)| a).collect();
            groups.push(moved.into_iter().map(|(_, a)| a).collect());
        }
        order(&mut groups);
        groups.truncate(DAILY_MIXES);
        let top: HashSet<&str> = ranked.iter().map(|(a, _)| *a).collect();
        let mut mixes = Vec::new();
        for (n, group) in groups.iter().enumerate() {
            let members: HashSet<&str> = group.iter().map(|(a, _)| *a).collect();
            let key = key_of(group[0].0);
            let seed = seed.wrapping_add(n as u64);
            let by_jitter = |songs: Vec<&'a Song>| {
                let mut keyed: Vec<_> = songs
                    .into_iter()
                    .map(|s| (jitter(seed, &s.mbid), s))
                    .collect();
                keyed.sort_by(|(ja, a), (jb, b)| ja.total_cmp(jb).then(a.mbid.cmp(&b.mbid)));
                keyed.into_iter().map(|(_, s)| s).collect::<Vec<_>>()
            };
            let own = |s: &&Song| {
                s.artist_mbid
                    .as_deref()
                    .is_some_and(|a| members.contains(a))
            };
            let mut known: Vec<&Song> = self
                .catalog
                .iter()
                .copied()
                .filter(|s| own(s) && (self.w(s) > 0.0 || self.loved.contains(s.mbid.as_str())))
                .collect();
            known.sort_by(|a, b| self.w(b).total_cmp(&self.w(a)).then(a.mbid.cmp(&b.mbid)));
            known.truncate(40);
            let known = diverse(by_jitter(known), 5, MAX_TRACKS / 2);
            let unheard: Vec<&Song> = self
                .catalog
                .iter()
                .copied()
                .filter(|s| !self.heard(s))
                .collect();
            let (same, rest): (Vec<_>, Vec<_>) = unheard.into_iter().partition(own);
            let neighbours = rest.into_iter().filter(|s| {
                let a = s.artist_mbid.as_deref().unwrap_or("");
                !top.contains(a) && s.year.is_some() && key_of_song(s) == key
            });
            let fresh = diverse(
                by_jitter(same)
                    .into_iter()
                    .chain(by_jitter(neighbours.collect())),
                4,
                MAX_TRACKS / 2,
            );
            let missing = diverse(
                self.unavailable().filter(own).collect::<Vec<_>>(),
                3,
                MAX_MISSING,
            );
            let tracks = interleave(&known, &fresh);
            let subtitle = {
                let who: Vec<&str> = group
                    .iter()
                    .filter_map(|(a, _)| names.get(a).copied())
                    .take(3)
                    .collect();
                let more = if group.len() > 3 { " and more" } else { "" };
                format!("{}{more}", who.join(", "))
            };
            let n = mixes.len() + 1;
            let title = format!("Daily Mix {n}");
            mixes.extend(self.mix(
                format!("daily-{n}"),
                "daily",
                &title,
                subtitle,
                tracks,
                missing,
            ));
        }
        mixes
    }
}

fn is_blocked(
    blocked: &HashSet<&str>,
    releases: &HashSet<&str>,
    artists: &HashSet<&str>,
    song: &Song,
) -> bool {
    blocked.contains(song.mbid.as_str())
        || song
            .artist_mbid
            .as_deref()
            .is_some_and(|a| artists.contains(a))
        || song
            .release_mbid
            .as_deref()
            .is_some_and(|r| releases.contains(r))
}

/// A song's decade by its own year, `0` when unknown.
fn decade(song: &Song) -> i32 {
    song.year.map_or(0, |y| i32::from(y) / 10 * 10)
}

fn key_of_song(song: &Song) -> (i32, &str) {
    (decade(song), song.country.as_deref().unwrap_or(""))
}

/// What a song says about taste. Add `genre:<name>` here when the mirror
/// carries genres; the profile and Discover pick it up unchanged.
fn taste_keys(song: &Song) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(country) = &song.country {
        keys.push(format!("country:{country}"));
    }
    if song.year.is_some() {
        keys.push(format!("decade:{}", decade(song)));
    }
    keys
}

/// The same song on another release is the same pick.
fn song_key(song: &Song) -> (String, String) {
    (
        song.artist_mbid.clone().unwrap_or_default(),
        song.title.trim().to_lowercase(),
    )
}

/// At most `per_artist` songs from each artist, in order, up to `n`.
fn diverse<'s>(
    songs: impl IntoIterator<Item = &'s Song>,
    per_artist: usize,
    n: usize,
) -> Vec<&'s Song> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    songs
        .into_iter()
        .filter(|s| {
            let seen = counts.entry(View::artist_of(s)).or_default();
            *seen += 1;
            *seen <= per_artist
        })
        .take(n)
        .collect()
}

fn per_release(songs: Vec<&Song>, per_release: usize) -> Vec<&Song> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    songs
        .into_iter()
        .filter(|s| {
            let seen = counts
                .entry(s.release_mbid.as_deref().unwrap_or(&s.mbid))
                .or_default();
            *seen += 1;
            *seen <= per_release
        })
        .collect()
}

/// One from each list in turn; the longer list carries on alone.
fn interleave<'s>(a: &[&'s Song], b: &[&'s Song]) -> Vec<&'s Song> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut a, mut b) = (a.iter(), b.iter());
    loop {
        match (a.next(), b.next()) {
            (None, None) => return out,
            (x, y) => out.extend(x.into_iter().chain(y).copied()),
        }
    }
}

/// FNV-1a over the parts, so the seed is the same on every machine and run.
fn hash64(parts: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in parts.iter().flat_map(|p| p.bytes().chain([0])) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// A stable pseudo-random number in `[0, 1)` for one key under one seed.
fn jitter(seed: u64, key: &str) -> f64 {
    let mixed = hash64(&[&seed.to_string(), key]);
    (mixed >> 11) as f64 / (1u64 << 53) as f64
}

/// `(UTC date, ISO week, UTC year)` of a Unix time.
fn calendar(now: u64) -> (String, String, i32) {
    let days = i64::try_from(now / DAY).unwrap_or(0);
    let (year, month, day) = civil(days);
    // The week belongs to the year of its Thursday.
    let monday = days - (days + 3).rem_euclid(7);
    let thursday = monday + 3;
    let (iso_year, ..) = civil(thursday);
    let week = (thursday - days_from_civil(iso_year, 1, 1)) / 7 + 1;
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{iso_year:04}-W{week:02}"),
        year,
    )
}

/// Days since 1970-01-01 to a proleptic Gregorian date.
fn civil(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (yoe + era * 400) as i32 + i32::from(month <= 2);
    (year, month, day)
}

fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_796_774_400 + 12 * 3600; // 2026-12-09 12:00 UTC
    const DAYS: u64 = DAY;

    fn song(n: usize, artist: usize, country: &str, year: i16) -> Song {
        Song {
            mbid: format!("00000000-0000-4000-8000-{n:012}"),
            title: format!("Song {n}"),
            artist_mbid: Some(format!("a0000000-0000-4000-8000-{artist:012}")),
            artist: Some(format!("Artist {artist}")),
            country: Some(country.into()),
            release_mbid: Some(format!("b0000000-0000-4000-8000-{:012}", n / 6)),
            release: Some(format!("Album {}", n / 6)),
            year: Some(year),
            ..Song::default()
        }
    }

    fn listen(s: &Song, plays: u32, skips: u32, days_ago: u64, recent: u32) -> Listen {
        Listen {
            mbid: s.mbid.clone(),
            plays,
            skips,
            last: NOW - days_ago * DAYS,
            recent,
        }
    }

    /// One request's candidates and the playable subset of them.
    #[derive(Default)]
    struct Case {
        candidates: Candidates,
        playable: Playable,
    }

    impl Case {
        fn add(&mut self, s: Song) {
            self.playable
                .insert(s.mbid.clone(), format!("t-{}", s.mbid));
            self.add_unplayable(s);
        }

        fn add_unplayable(&mut self, s: Song) {
            self.candidates.add_songs([s]);
        }

        fn build(&self, user: &str, now: u64) -> Mixes {
            build(user, now, &self.candidates, &self.playable)
        }
    }

    /// Songs 0..60 by artists 0..10, all playable, 1990s GB. The member
    /// plays songs 0..30 heavily; songs 100.. are 2026 releases by artist 0.
    fn member() -> Case {
        let mut case = Case::default();
        for n in 0..60 {
            let s = song(n, n / 6, "GB", 1994);
            if n < 30 {
                let recent = if n < 12 { 4 } else { 0 };
                let days_ago = if n < 12 { 3 } else { 90 + n as u64 };
                case.candidates
                    .history
                    .push(listen(&s, 5, 0, days_ago, recent));
            }
            case.add(s);
        }
        for n in 100..112 {
            case.add(song(n, 0, "GB", 2026));
        }
        case
    }

    fn ids(mix: &Mix) -> Vec<&str> {
        mix.tracks.iter().map(|t| t.mbid.as_str()).collect()
    }

    fn find<'a>(out: &'a Mixes, id: &str) -> Option<&'a Mix> {
        out.mixes.iter().find(|m| m.id == id)
    }

    #[test]
    fn calendar_dates_and_iso_weeks() {
        assert_eq!(
            calendar(NOW),
            ("2026-12-09".into(), "2026-W50".into(), 2026)
        );
        // 2021-01-03 is a Sunday that still belongs to ISO 2020-W53.
        assert_eq!(calendar(1_609_632_000).1, "2020-W53");
        assert_eq!(calendar(0).0, "1970-01-01");
    }

    #[test]
    fn same_member_and_day_gives_the_same_mixes_and_the_next_day_reshuffles() {
        let case = member();
        let a = serde_json::to_string(&case.build("member-1", NOW)).unwrap();
        assert_eq!(
            a,
            serde_json::to_string(&case.build("member-1", NOW)).unwrap()
        );
        let tomorrow = case.build("member-1", NOW + DAY);
        let today = case.build("member-1", NOW);
        let (d_today, d_next) = (
            find(&today, "daily-1").unwrap(),
            find(&tomorrow, "daily-1").unwrap(),
        );
        assert_ne!(ids(d_today), ids(d_next));
        // On Repeat does not rotate by day.
        assert_eq!(
            ids(find(&today, "on-repeat").unwrap()),
            ids(find(&tomorrow, "on-repeat").unwrap())
        );
    }

    #[test]
    fn the_answer_never_carries_the_member_id() {
        let mut case = member();
        case.candidates
            .marks
            .push(Mark::LoveTrack(song(1, 0, "GB", 1994).mbid));
        let body = serde_json::to_string(&case.build("member-secret-77", NOW)).unwrap();
        assert!(!body.contains("member-secret-77") && !body.contains("secret"));
    }

    #[test]
    fn little_listening_is_no_history_and_a_like_is_enough() {
        let mut case = member();
        case.candidates.history.truncate(1);
        let out = case.build("m", NOW);
        assert_eq!((out.mixes.len(), out.reason), (0, Some("no_history")));
        case.candidates.marks.push(Mark::LoveRelease(
            "b0000000-0000-4000-8000-000000000000".into(),
        ));
        assert_eq!(case.build("m", NOW).reason, None);
    }

    #[test]
    fn on_repeat_and_rewind_follow_their_windows() {
        let case = member();
        let out = case.build("m", NOW);
        let repeat = find(&out, "on-repeat").unwrap();
        assert_eq!(repeat.tracks.len(), 12);
        let on: HashSet<_> = ids(repeat).into_iter().collect();
        assert!(on.iter().all(|m| case
            .candidates
            .history
            .iter()
            .any(|l| l.mbid == *m && l.recent > 0)));
        let rewind = find(&out, "repeat-rewind").unwrap();
        assert_eq!(rewind.tracks.len(), 18);
        assert!(ids(rewind).iter().all(|m| !on.contains(m)));
        assert!(repeat.missing.is_empty() && rewind.missing.is_empty());
    }

    #[test]
    fn discover_offers_only_unheard_songs_and_skips_what_the_member_blocked() {
        let mut case = member();
        let blocked = song(40, 6, "GB", 1994);
        case.candidates
            .marks
            .push(Mark::BlockTrack(blocked.mbid.clone()));
        case.candidates.marks.push(Mark::BlockRelease(
            song(50, 8, "GB", 1994).release_mbid.unwrap(),
        ));
        let silenced = song(0, 7, "GB", 1994).artist_mbid.unwrap();
        case.candidates
            .marks
            .push(Mark::BlockArtist(silenced.clone()));
        case.candidates.follow.push(silenced.clone());
        let out = case.build("m", NOW);
        let discover = find(&out, "discover").unwrap();
        assert!(ids(discover).iter().all(|m| !case
            .candidates
            .history
            .iter()
            .any(|l| l.mbid == *m)));
        for mix in &out.mixes {
            assert!(!mix.subtitle.contains("Artist 7"), "{}", mix.id);
            assert!(!ids(mix).contains(&blocked.mbid.as_str()), "{}", mix.id);
            assert!(
                mix.tracks
                    .iter()
                    .all(|t| t.artist_mbid.as_deref() != Some(silenced.as_str())),
                "{}",
                mix.id
            );
            assert!(
                mix.tracks
                    .iter()
                    .all(|t| t.release_mbid != song(50, 8, "GB", 1994).release_mbid),
                "{}",
                mix.id
            );
        }
    }

    #[test]
    fn release_radar_keeps_new_releases_by_followed_and_loved_artists_newest_first() {
        let mut case = member();
        // Artist 9 is followed and has a fresh album; artist 0 is played a lot.
        for n in 200..210 {
            case.add(song(n, 9, "US", 2025));
        }
        case.candidates
            .follow
            .push(song(200, 9, "US", 2025).artist_mbid.unwrap());
        // A song the follow cannot play yet.
        case.add_unplayable(song(300, 9, "US", 2026));
        let out = case.build("m", NOW);
        let radar = find(&out, "release-radar").unwrap();
        let years: Vec<_> = radar.tracks.iter().map(|t| t.year.unwrap()).collect();
        assert!(years.iter().all(|y| *y >= 2025) && years.windows(2).all(|w| w[0] >= w[1]));
        assert!(radar
            .tracks
            .iter()
            .all(|t| t.available && t.track_id.is_some()));
        assert_eq!(radar.missing.len(), 1);
        assert!(!radar.missing[0].available && radar.missing[0].track_id.is_none());
    }

    #[test]
    fn time_capsule_is_the_dominant_earlier_decade_with_liked_songs_first() {
        let mut case = member();
        let liked = song(55, 9, "GB", 1994);
        case.candidates
            .marks
            .push(Mark::LoveTrack(liked.mbid.clone()));
        let out = case.build("m", NOW);
        let capsule = find(&out, "time-capsule").unwrap();
        assert_eq!(capsule.subtitle, "Songs from the 1990s");
        assert_eq!(capsule.tracks[0].mbid, liked.mbid);
        assert!(capsule
            .tracks
            .iter()
            .all(|t| t.year.is_some_and(|y| (1990..2000).contains(&y))));
        // A member who only plays this decade has no capsule.
        let mut now_only = member();
        for s in &mut now_only.candidates.songs {
            s.year = Some(2025);
        }
        assert!(find(&now_only.build("m", NOW), "time-capsule").is_none());
    }

    #[test]
    fn daily_mixes_split_known_artists_into_stable_groups_with_new_songs_between() {
        let case = member();
        let out = case.build("m", NOW);
        let daily: Vec<_> = out.mixes.iter().filter(|m| m.kind == "daily").collect();
        assert!(!daily.is_empty() && daily.len() <= 6);
        assert_eq!(daily[0].id, "daily-1");
        for mix in &daily {
            assert!(mix.tracks.len() >= MIN_TRACKS && mix.tracks.len() <= MAX_TRACKS);
            let known = mix
                .tracks
                .iter()
                .filter(|t| case.candidates.history.iter().any(|l| l.mbid == t.mbid))
                .count();
            assert!(
                known > 0 && known < mix.tracks.len(),
                "{} mixes known and new",
                mix.id
            );
        }
        // The same artist is never in two groups' known songs.
        let mut seen = HashSet::new();
        for mix in &daily {
            for t in mix
                .tracks
                .iter()
                .filter(|t| case.candidates.history.iter().any(|l| l.mbid == t.mbid))
            {
                assert!(seen.insert(&t.mbid), "{} repeats {}", mix.id, t.mbid);
            }
        }
    }

    #[test]
    fn missing_songs_are_unplayable_distinct_and_capped() {
        let mut case = member();
        for n in 400..440 {
            case.add_unplayable(song(n, 1, "GB", 1994));
        }
        let out = case.build("m", NOW);
        for mix in &out.mixes {
            assert!(mix.missing.len() <= MAX_MISSING);
            let shown: HashSet<_> = mix.tracks.iter().map(|t| &t.mbid).collect();
            assert!(
                mix.missing
                    .iter()
                    .all(|t| !t.available && !shown.contains(&t.mbid)),
                "{}",
                mix.id
            );
        }
    }

    #[test]
    fn wanted_artists_rank_the_followed_and_the_most_played_first() {
        let mut case = member();
        let unplayed = song(900, 77, "FR", 2025);
        case.add_unplayable(unplayed.clone());
        case.candidates
            .follow
            .push(unplayed.artist_mbid.clone().unwrap());
        let wanted = wanted_artists(&case.candidates);
        assert!(wanted.len() <= 30);
        assert!(wanted.contains(&unplayed.artist_mbid.unwrap()));
        // Compilation credits are played a lot but are never an artist to expand.
        for (n, placeholder) in PLACEHOLDER_ARTISTS.iter().enumerate() {
            let mut song = song(950 + n, 0, "GB", 1994);
            song.artist_mbid = Some((*placeholder).into());
            case.candidates.history.push(listen(&song, 50, 0, 1, 5));
            case.candidates.follow.push((*placeholder).into());
            case.add(song);
        }
        let wanted = wanted_artists(&case.candidates);
        assert!(PLACEHOLDER_ARTISTS
            .iter()
            .all(|p| !wanted.contains(&(*p).to_owned())));
    }

    #[test]
    fn candidates_are_the_most_played_then_the_liked_and_never_exceed_the_cap() {
        let history: Vec<Listen> = (0..2_000)
            .map(|n| listen(&song(n, 0, "GB", 1994), 1 + (n % 7) as u32, 0, 1, 0))
            .collect();
        let liked = song(5_000, 1, "GB", 1994).mbid;
        let marks = vec![
            Mark::LoveTrack(liked.clone()),
            Mark::LoveTrack(history[6].mbid.clone()),
            Mark::BlockTrack("ignored".into()),
        ];
        let known = known_recordings(&history, &marks);
        assert_eq!(known.len(), MAX_PLAYED + 1);
        assert_eq!(known.iter().filter(|m| **m == history[6].mbid).count(), 1);
        assert_eq!(known.last(), Some(&liked));
        let played_weight =
            |mbid: &String| history.iter().find(|l| l.mbid == *mbid).map(|l| l.plays);
        assert_eq!(played_weight(&known[0]), Some(7));
        let mut c = Candidates::new(history, marks, Vec::new());
        c.add_songs((0..4_000).map(|n| song(n % 3_500, 2, "GB", 1994)));
        assert_eq!(c.recordings().len(), MAX_CANDIDATES);
    }
}
