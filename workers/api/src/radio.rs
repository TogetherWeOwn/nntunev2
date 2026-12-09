//! `GET /v1/radio`: songs the caller can play that sound like a few seeds.
//!
//! The whole playable set is too slow to build, so songs are ranked first
//! ([`shortlist`]) and only the best few are checked for playability
//! ([`items`]). The mirror is too slow to read for every song on every
//! request, so each song's [`Features`] are cached in the app database and
//! the mirror is asked only for [`FILL_MAX`] songs not cached yet ([`plan`],
//! [`merge`]). Nothing here reads a database. The mirror has no genres or related artists
//! yet, so similarity is artist, album, country, artist type and era; a genre
//! term is one more line in [`score`] once [`Features`] carries genres.

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet, VecDeque},
};

use crate::catalogue::{is_catalogue_mbid, track_response, Playable, TrackDbRow, TrackResponse};

pub const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
pub const MAX_SEEDS: usize = 10;
/// The most songs one radio checks for playability.
const SHORTLIST_MIN: usize = 30;
const SHORTLIST_MAX: usize = 300;
/// The most songs one radio reads from the mirror to fill the cache.
pub const FILL_MAX: usize = 60;

const SAME_ARTIST: i32 = 100;
const SAME_ALBUM: i32 = 20;
const SAME_COUNTRY: i32 = 10;
const SAME_ARTIST_TYPE: i32 = 3;
const ERA_REACH: i32 = 15;
const REPEAT_ARTIST: i32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Track,
    Artist,
    Album,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Artist => "artist",
            Self::Album => "album",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seed {
    pub kind: Kind,
    pub mbid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioQuery {
    pub seeds: Vec<Seed>,
    pub limit: usize,
}

/// Parse the raw query string: `seed` once, 1 to 10 distinct `kind:mbid`
/// entries (`track`, `artist` or `album`) joined by commas, and `limit` once
/// (1 to 100, default 50); anything else is refused.
pub fn parse_radio_query(raw: &str) -> Option<RadioQuery> {
    let (mut seeds, mut seen, mut limit) = (Vec::new(), false, None);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "seed" if !seen => {
                seen = true;
                for entry in value.split(',') {
                    let (kind, mbid) = entry.split_once(':')?;
                    let kind = match kind {
                        "track" => Kind::Track,
                        "artist" => Kind::Artist,
                        "album" => Kind::Album,
                        _ => return None,
                    };
                    let mbid = mbid.to_ascii_lowercase();
                    if !is_catalogue_mbid(&mbid) {
                        return None;
                    }
                    let seed = Seed { kind, mbid };
                    if !seeds.contains(&seed) {
                        seeds.push(seed);
                    }
                }
            }
            "limit" if limit.is_none() && value.bytes().all(|b| b.is_ascii_digit()) => {
                limit = Some(value.parse().unwrap_or(0))
            }
            _ => return None,
        }
    }
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    ((1..=MAX_SEEDS).contains(&seeds.len()) && (1..=MAX_LIMIT).contains(&limit))
        .then_some(RadioQuery { seeds, limit })
}

/// What the ranking compares: one song's, or what a seed stands for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Features {
    pub artist_mbid: Option<String>,
    pub release_group_mbid: Option<String>,
    pub year: Option<i16>,
    pub country: Option<String>,
    pub artist_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSeed {
    pub seed: Seed,
    pub title: String,
    pub artist: Option<String>,
    pub features: Features,
}

impl ResolvedSeed {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "kind": self.seed.kind.name(),
            "mbid": self.seed.mbid,
            "title": self.title,
            "artist": self.artist,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub track: TrackDbRow,
    pub features: Features,
}

/// What a radio ranks: every seed, and the songs (the shared library's, and
/// the track seeds).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pool {
    pub seeds: Vec<ResolvedSeed>,
    pub candidates: Vec<Candidate>,
}

/// Split the ingested recordings into the songs already cached and the first
/// [`FILL_MAX`] ids that are not, in the order given.
pub fn plan(ingested: Vec<(String, Option<Candidate>)>) -> (Vec<Candidate>, Vec<String>) {
    let mut missing = Vec::new();
    let mut cached = Vec::new();
    for (mbid, song) in ingested {
        match song {
            Some(song) => cached.push(song),
            None if missing.len() < FILL_MAX => missing.push(mbid),
            None => (),
        }
    }
    (cached, missing)
}

/// The pool a radio ranks: the mirror's answer plus the cached songs it did
/// not repeat, and the mirror's songs that were asked for to fill the cache.
pub fn merge(cached: Vec<Candidate>, mut pool: Pool, missing: &[String]) -> (Pool, Vec<Candidate>) {
    let filled: Vec<Candidate> = pool
        .candidates
        .iter()
        .filter(|c| missing.contains(&c.track.recording_mbid))
        .cloned()
        .collect();
    let have: HashSet<String> = pool
        .candidates
        .iter()
        .map(|c| c.track.recording_mbid.clone())
        .collect();
    pool.candidates.extend(
        cached
            .into_iter()
            .filter(|c| !have.contains(&c.track.recording_mbid)),
    );
    (pool, filled)
}

fn score(seed: &Features, song: &Features) -> i32 {
    let same = |a: &Option<String>, b: &Option<String>| a.is_some() && a == b;
    let era = match (seed.year, song.year) {
        (Some(a), Some(b)) => (ERA_REACH - i32::from(a.abs_diff(b))).max(0),
        _ => 0,
    };
    [
        (same(&seed.artist_mbid, &song.artist_mbid), SAME_ARTIST),
        (
            same(&seed.release_group_mbid, &song.release_group_mbid),
            SAME_ALBUM,
        ),
        (same(&seed.country, &song.country), SAME_COUNTRY),
        (same(&seed.artist_type, &song.artist_type), SAME_ARTIST_TYPE),
    ]
    .into_iter()
    .filter_map(|(hit, weight)| hit.then_some(weight))
    .sum::<i32>()
        + era
}

fn tiebreak(key: &str, mbid: &str) -> u64 {
    key.bytes()
        .chain(std::iter::once(0))
        .chain(mbid.bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

/// Indices of up to `limit` songs, best first. A song scores against every
/// profile, summed; each pick lowers the score of the same artist's other
/// songs, so a radio is not one artist end to end. `key` and the song's MBID
/// settle ties, so the same input always gives the same order.
pub fn rank(
    key: &str,
    profiles: &[&Features],
    songs: &[(&str, &Features)],
    limit: usize,
) -> Vec<usize> {
    let base: Vec<i32> = songs
        .iter()
        .map(|(_, song)| profiles.iter().map(|seed| score(seed, song)).sum())
        .collect();
    let ties: Vec<u64> = songs.iter().map(|(mbid, _)| tiebreak(key, mbid)).collect();
    let worth = |i: usize, repeats: i32| {
        (
            base[i] - REPEAT_ARTIST * repeats,
            Reverse(ties[i]),
            Reverse(songs[i].0),
        )
    };
    // A pick only changes its own artist's scores, so each artist keeps its
    // songs best first and only its next song can be the next pick overall.
    let mut by_artist: HashMap<Option<&str>, Vec<usize>> = HashMap::new();
    for (i, (_, song)) in songs.iter().enumerate() {
        by_artist
            .entry(song.artist_mbid.as_deref())
            .or_default()
            .push(i);
    }
    let mut queues: Vec<(bool, VecDeque<usize>)> = by_artist
        .into_iter()
        .map(|(artist, mut ids)| {
            ids.sort_by_key(|&i| Reverse(worth(i, 0)));
            (artist.is_some(), ids.into())
        })
        .collect();
    let mut picks = vec![0; queues.len()];
    let mut heads: BinaryHeap<_> = queues
        .iter()
        .enumerate()
        .filter_map(|(group, (_, ids))| ids.front().map(|&i| (worth(i, 0), group)))
        .collect();
    let mut order = Vec::new();
    while order.len() < limit {
        let Some((_, group)) = heads.pop() else { break };
        let (has_artist, ids) = &mut queues[group];
        let Some(best) = ids.pop_front() else { break };
        order.push(best);
        picks[group] += i32::from(*has_artist);
        if let Some(&next) = ids.front() {
            heads.push((worth(next, picks[group]), group));
        }
    }
    order
}

/// The songs worth a playability check, best first: a track seed's own
/// recording leads, then the ranked rest, up to three times `limit` and never
/// more than [`SHORTLIST_MAX`]. No other seed recording comes back, and each
/// song once.
pub fn shortlist<'a>(query: &RadioQuery, pool: &'a Pool) -> Vec<&'a Candidate> {
    let seeded: HashSet<&str> = query
        .seeds
        .iter()
        .filter(|seed| seed.kind == Kind::Track)
        .map(|seed| seed.mbid.as_str())
        .collect();
    let lead = query
        .seeds
        .first()
        .filter(|seed| seed.kind == Kind::Track)
        .and_then(|seed| {
            pool.candidates
                .iter()
                .find(|c| c.track.recording_mbid == seed.mbid)
        });
    let rest: Vec<&Candidate> = pool
        .candidates
        .iter()
        .filter(|c| !seeded.contains(c.track.recording_mbid.as_str()))
        .collect();
    let key = query
        .seeds
        .iter()
        .map(|seed| format!("{}:{}", seed.kind.name(), seed.mbid))
        .collect::<Vec<_>>()
        .join(",");
    let profiles: Vec<&Features> = pool.seeds.iter().map(|seed| &seed.features).collect();
    let songs: Vec<(&str, &Features)> = rest
        .iter()
        .map(|c| (c.track.recording_mbid.as_str(), &c.features))
        .collect();
    let room = (query.limit * 3).clamp(SHORTLIST_MIN, SHORTLIST_MAX) - usize::from(lead.is_some());
    let ranked = rank(&key, &profiles, &songs, room)
        .into_iter()
        .map(|i| rest[i]);
    lead.into_iter().chain(ranked).collect()
}

/// The radio itself: the first `limit` of the shortlist that is playable, in
/// rank order, each with the track id browser play opens. A song with the
/// same title and artist as one already picked is skipped: the library holds
/// such songs as separate recordings.
pub fn items(shortlist: &[&Candidate], playable: &Playable, limit: usize) -> Vec<TrackResponse> {
    let mut picked: HashSet<(String, &str)> = HashSet::new();
    shortlist
        .iter()
        .filter(|c| playable.contains(&c.track.recording_mbid))
        .filter(|c| {
            c.track
                .artist_mbid
                .as_deref()
                .is_none_or(|artist| picked.insert((c.track.title.to_lowercase(), artist)))
        })
        .take(limit)
        .map(|c| {
            let mut track = track_response(&c.track, true);
            track.track_id =
                playable.track_id(&c.track.recording_mbid, Some(&c.track.release_mbid));
            track
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARTIST_A: &str = "aaaaaaaa-0000-4000-8000-00000000000a";
    const ARTIST_B: &str = "aaaaaaaa-0000-4000-8000-00000000000b";

    fn song(artist: &str, year: i16, country: &str) -> Features {
        Features {
            artist_mbid: Some(artist.into()),
            year: Some(year),
            country: Some(country.into()),
            ..Default::default()
        }
    }

    fn mbid(n: usize) -> String {
        format!("bbbbbbbb-0000-4000-8000-{n:012}")
    }

    fn candidate(n: usize, features: Features) -> Candidate {
        Candidate {
            track: TrackDbRow {
                release_mbid: "cccccccc-0000-4000-8000-000000000001".into(),
                recording_mbid: mbid(n),
                title: format!("Song {n}"),
                duration_ms: None,
                medium_no: None,
                track_no: None,
                release_title: "Album".into(),
                artist_mbid: features.artist_mbid.clone(),
                artist_name: None,
            },
            features,
        }
    }

    fn seed(kind: Kind, id: &str) -> Seed {
        Seed {
            kind,
            mbid: id.into(),
        }
    }

    fn resolved(kind: Kind, id: &str, features: Features) -> ResolvedSeed {
        ResolvedSeed {
            seed: seed(kind, id),
            title: "Seed".into(),
            artist: None,
            features,
        }
    }

    fn playable_of(pool: &Pool) -> Playable {
        playable_except(pool, &[])
    }

    fn playable_except(pool: &Pool, skip: &[&str]) -> Playable {
        pool.candidates
            .iter()
            .filter(|c| !skip.contains(&c.track.recording_mbid.as_str()))
            .map(|c| {
                (
                    c.track.recording_mbid.clone(),
                    Some(format!("id-{}", c.track.title)),
                )
            })
            .collect()
    }

    fn mbids(items: &[TrackResponse]) -> Vec<&str> {
        items.iter().map(|t| t.mbid.as_str()).collect()
    }

    #[test]
    fn query_string_follows_the_documented_contract() {
        let one = format!("seed=track:{}", mbid(1).to_uppercase());
        let parsed = parse_radio_query(&one).unwrap();
        assert_eq!(parsed.seeds, [seed(Kind::Track, &mbid(1))]);
        assert_eq!(parsed.limit, DEFAULT_LIMIT);
        let many = format!(
            "seed=artist:{},album:{},track:{}&limit=100",
            mbid(1),
            mbid(2),
            mbid(3)
        );
        let parsed = parse_radio_query(&many).unwrap();
        assert_eq!(parsed.seeds.len(), 3);
        assert_eq!(parsed.limit, 100);
        let twice = format!("seed=artist:{0},artist:{0}", mbid(1));
        assert_eq!(parse_radio_query(&twice).unwrap().seeds.len(), 1);
        let eleven = (0..11)
            .map(|n| format!("artist:{}", mbid(n)))
            .collect::<Vec<_>>()
            .join(",");
        let ten = (0..10)
            .map(|n| format!("artist:{}", mbid(n)))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse_radio_query(&format!("seed={ten}")).is_some());
        let id = mbid(1);
        for bad in [
            String::new(),
            "limit=5".into(),
            format!("seed={eleven}"),
            format!("seed=track:{id}&seed=track:{id}"),
            format!("seed=label:{id}"),
            format!("seed={id}"),
            "seed=track:nope".into(),
            format!("seed=track:{id},"),
            format!("seed=track:{id}&limit=0"),
            format!("seed=track:{id}&limit=101"),
            format!("seed=track:{id}&limit=%2B5"),
            format!("seed=track:{id}&limit=5&limit=6"),
            format!("seed=track:{id}&offset=1"),
        ] {
            assert_eq!(parse_radio_query(&bad), None, "{bad}");
        }
    }

    #[test]
    fn nothing_to_rank_is_an_empty_radio() {
        assert!(rank("k", &[&Features::default()], &[], 10).is_empty());
        let query = RadioQuery {
            seeds: vec![seed(Kind::Artist, ARTIST_A)],
            limit: 10,
        };
        let pool = Pool {
            seeds: vec![resolved(Kind::Artist, ARTIST_A, Features::default())],
            candidates: Vec::new(),
        };
        assert!(shortlist(&query, &pool).is_empty());
        assert!(items(&[], &Playable::default(), 10).is_empty());
    }

    #[test]
    fn score_weighs_artist_then_album_then_country_type_and_era() {
        let seed = Features {
            artist_mbid: Some(ARTIST_A.into()),
            release_group_mbid: Some("g".into()),
            year: Some(1990),
            country: Some("GB".into()),
            artist_type: Some("Group".into()),
        };
        assert_eq!(score(&seed, &seed), 100 + 20 + 10 + 3 + 15);
        assert_eq!(
            score(
                &seed,
                &Features {
                    year: Some(1995),
                    ..Default::default()
                }
            ),
            10
        );
        assert_eq!(
            score(
                &seed,
                &Features {
                    year: Some(2020),
                    ..Default::default()
                }
            ),
            0
        );
        assert_eq!(score(&Features::default(), &Features::default()), 0);
    }

    #[test]
    fn same_seeds_and_songs_give_the_same_order() {
        let candidates: Vec<Candidate> = (0..30)
            .map(|n| candidate(n, song(ARTIST_B, 2000, "US")))
            .collect();
        let songs = |order: &[usize]| -> Vec<(&str, &Features)> {
            order
                .iter()
                .map(|&i| {
                    (
                        candidates[i].track.recording_mbid.as_str(),
                        &candidates[i].features,
                    )
                })
                .collect()
        };
        let forward: Vec<usize> = (0..30).collect();
        let backward: Vec<usize> = (0..30).rev().collect();
        let seed = song(ARTIST_A, 2000, "US");
        let named = |order: &[usize], key: &str| -> Vec<String> {
            let songs = songs(order);
            rank(key, &[&seed], &songs, 30)
                .into_iter()
                .map(|i| songs[i].0.to_owned())
                .collect()
        };
        assert_eq!(named(&forward, "k"), named(&forward, "k"));
        assert_eq!(named(&forward, "k"), named(&backward, "k"));
        assert_ne!(named(&forward, "k"), named(&forward, "other seeds"));
    }

    #[test]
    fn a_track_seed_leads_and_no_seed_recording_repeats() {
        let candidates: Vec<Candidate> = (1..=6)
            .map(|n| candidate(n, song(ARTIST_A, 1990, "GB")))
            .collect();
        let pool = Pool {
            seeds: vec![
                resolved(Kind::Track, &mbid(4), candidates[3].features.clone()),
                resolved(Kind::Track, &mbid(2), candidates[1].features.clone()),
            ],
            candidates,
        };
        let query = RadioQuery {
            seeds: vec![seed(Kind::Track, &mbid(4)), seed(Kind::Track, &mbid(2))],
            limit: 50,
        };
        let playable = playable_of(&pool);
        let radio = items(&shortlist(&query, &pool), &playable, query.limit);
        let ids = mbids(&radio);
        assert_eq!(ids.len(), 5);
        assert_eq!(ids[0], mbid(4));
        assert!(!ids[1..].contains(&mbid(4).as_str()) && !ids.contains(&mbid(2).as_str()));
        assert_eq!(radio[0].track_id.as_deref(), Some("id-Song 4"));
        assert!(radio.iter().all(|t| t.available));

        let unplayable = playable_except(&pool, &[mbid(4).as_str()]);
        let radio = items(&shortlist(&query, &pool), &unplayable, query.limit);
        assert_eq!(radio.len(), 4);
        assert!(!mbids(&radio).contains(&mbid(4).as_str()));

        let capped = RadioQuery { limit: 3, ..query };
        assert_eq!(items(&shortlist(&capped, &pool), &playable, 3).len(), 3);
    }

    #[test]
    fn the_shortlist_is_three_limits_and_never_over_the_cap() {
        let candidates: Vec<Candidate> = (0..400)
            .map(|n| candidate(n, song(ARTIST_A, 1990, "GB")))
            .collect();
        let pool = Pool {
            seeds: vec![resolved(Kind::Artist, ARTIST_A, song(ARTIST_A, 1990, "GB"))],
            candidates,
        };
        let size = |limit| {
            let query = RadioQuery {
                seeds: vec![seed(Kind::Artist, ARTIST_A)],
                limit,
            };
            shortlist(&query, &pool).len()
        };
        assert_eq!(
            (size(1), size(50), size(100), size(400)),
            (30, 150, 300, 300)
        );
    }

    #[test]
    fn items_skip_what_is_not_playable_and_fill_from_the_next() {
        let candidates: Vec<Candidate> = (1..=5)
            .map(|n| candidate(n, song(ARTIST_A, 1990, "GB")))
            .collect();
        let pool = Pool {
            seeds: vec![resolved(Kind::Artist, ARTIST_A, song(ARTIST_A, 1990, "GB"))],
            candidates,
        };
        let query = RadioQuery {
            seeds: vec![seed(Kind::Artist, ARTIST_A)],
            limit: 2,
        };
        let shortlisted = shortlist(&query, &pool);
        let first = shortlisted[0].track.recording_mbid.clone();
        let playable = playable_except(&pool, &[first.as_str()]);
        let radio = items(&shortlisted, &playable, 2);
        let expected: Vec<&str> = shortlisted[1..3]
            .iter()
            .map(|c| c.track.recording_mbid.as_str())
            .collect();
        assert_eq!(mbids(&radio), expected);
    }

    #[test]
    fn a_radio_is_not_one_artist_end_to_end() {
        let mut candidates: Vec<Candidate> = (0..10)
            .map(|n| candidate(n, song(ARTIST_A, 1990, "GB")))
            .collect();
        candidates.extend((10..20).map(|n| candidate(n, song(ARTIST_B, 1990, "GB"))));
        let pool = Pool {
            seeds: vec![resolved(Kind::Artist, ARTIST_A, song(ARTIST_A, 1990, "GB"))],
            candidates,
        };
        let query = RadioQuery {
            seeds: vec![seed(Kind::Artist, ARTIST_A)],
            limit: 10,
        };
        let radio = items(&shortlist(&query, &pool), &playable_of(&pool), query.limit);
        let artist = |i: usize| radio[i].artist_mbid.as_deref();
        assert!((0..4).all(|i| artist(i) == Some(ARTIST_A)));
        assert_eq!(artist(4), Some(ARTIST_B));
        assert!(
            radio
                .iter()
                .filter(|t| t.artist_mbid.as_deref() == Some(ARTIST_A))
                .count()
                <= 7
        );
    }

    #[test]
    fn several_seeds_add_up() {
        let candidates = [
            candidate(1, song(ARTIST_A, 1970, "GB")),
            candidate(2, song(ARTIST_B, 2010, "US")),
        ];
        let by_a = [&song(ARTIST_A, 1970, "GB")];
        let both = [
            &song(ARTIST_A, 1970, "GB"),
            &song(ARTIST_B, 2010, "US"),
            &song(ARTIST_B, 2010, "US"),
        ];
        let songs: Vec<(&str, &Features)> = candidates
            .iter()
            .map(|c| (c.track.recording_mbid.as_str(), &c.features))
            .collect();
        assert_eq!(rank("k", &by_a, &songs, 2), [0, 1]);
        assert_eq!(rank("k", &both, &songs, 2), [1, 0]);
    }

    #[test]
    fn the_same_title_by_the_same_artist_plays_once() {
        let mut candidates: Vec<Candidate> = (1..=6)
            .map(|n| candidate(n, song(ARTIST_A, 1990, "GB")))
            .collect();
        // 1 leads; 2 is its twin; 3 and 4 are twins, as are 5 and 6 but by two artists.
        candidates[1].track.title = "KARMA police".into();
        candidates[0].track.title = "Karma Police".into();
        candidates[2].track.title = "Lucky".into();
        candidates[3].track.title = "lucky".into();
        candidates[4].track.title = "Airbag".into();
        candidates[5].track.title = "Airbag".into();
        candidates[5].track.artist_mbid = Some(ARTIST_B.into());
        let pool = Pool {
            seeds: vec![resolved(
                Kind::Track,
                &mbid(1),
                candidates[0].features.clone(),
            )],
            candidates,
        };
        let query = RadioQuery {
            seeds: vec![seed(Kind::Track, &mbid(1))],
            limit: 10,
        };
        let radio = items(&shortlist(&query, &pool), &playable_of(&pool), query.limit);
        let titles: Vec<&str> = radio.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles[0], "Karma Police");
        assert_eq!(radio.len(), 4, "{titles:?}");
        let lowered: Vec<String> = radio.iter().map(|t| t.title.to_lowercase()).collect();
        assert_eq!(lowered.iter().filter(|t| *t == "lucky").count(), 1);
        assert_eq!(lowered.iter().filter(|t| *t == "airbag").count(), 2);
        assert!(!lowered[1..].contains(&"karma police".to_owned()));
    }

    #[test]
    fn a_twin_takes_the_place_of_an_unplayable_pick() {
        let mut candidates: Vec<Candidate> = (1..=2)
            .map(|n| candidate(n, song(ARTIST_A, 1990, "GB")))
            .collect();
        candidates[0].track.title = "Lucky".into();
        candidates[1].track.title = "Lucky".into();
        let pool = Pool {
            seeds: vec![resolved(Kind::Artist, ARTIST_A, song(ARTIST_A, 1990, "GB"))],
            candidates,
        };
        let query = RadioQuery {
            seeds: vec![seed(Kind::Artist, ARTIST_A)],
            limit: 10,
        };
        let shortlisted = shortlist(&query, &pool);
        let playable = playable_except(&pool, &[shortlisted[0].track.recording_mbid.as_str()]);
        let radio = items(&shortlisted, &playable, 10);
        assert_eq!(
            mbids(&radio),
            [shortlisted[1].track.recording_mbid.as_str()]
        );
    }

    #[test]
    fn the_mirror_is_asked_for_sixty_missing_songs_in_order() {
        let ingested: Vec<(String, Option<Candidate>)> = (0..200)
            .map(|n| {
                let cached = (n % 4 == 0).then(|| candidate(n, song(ARTIST_A, 1990, "GB")));
                (mbid(n), cached)
            })
            .collect();
        let (cached, missing) = plan(ingested);
        assert_eq!(cached.len(), 50);
        let wanted: Vec<String> = (0..200)
            .filter(|n| n % 4 != 0)
            .take(FILL_MAX)
            .map(mbid)
            .collect();
        assert_eq!(missing, wanted);
        assert_eq!(plan(Vec::new()), (Vec::new(), Vec::new()));
    }

    #[test]
    fn merge_adds_cached_songs_and_returns_only_the_ones_it_filled() {
        let fresh = candidate(1, song(ARTIST_A, 1990, "GB"));
        let seeded = candidate(2, song(ARTIST_A, 1990, "GB"));
        let cached = vec![
            candidate(2, song(ARTIST_B, 1, "US")),
            candidate(3, song(ARTIST_B, 1, "US")),
        ];
        let pool = Pool {
            seeds: Vec::new(),
            candidates: vec![fresh.clone(), seeded.clone()],
        };
        let (pool, filled) = merge(cached.clone(), pool, &[mbid(1)]);
        assert_eq!(filled.as_slice(), std::slice::from_ref(&fresh));
        // The mirror's copy of a song both have wins; nothing is listed twice.
        assert_eq!(pool.candidates, [fresh, seeded, cached[1].clone()]);
    }
}
