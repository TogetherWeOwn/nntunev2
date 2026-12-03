//! Run planner: merges enabled charts into candidates and picks what to
//! request. Tracks on two or more charts rank first, then by best
//! position. The wiring slice supplies [`History`] and re-checks the
//! blocklist against each matched recording's full MB artist credits.

use crate::settings::{Settings, Source};
use crate::{Entry, FeedError};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

/// Artist credits kept per candidate; merging stays linear.
const MAX_CREDITS: usize = 50;
/// History lookups per run, however many candidates are already known.
pub const MAX_LOOKUPS: u32 = 100;

/// One fetched chart, in chart order.
pub struct Chart {
    pub source: Source,
    pub country: Option<String>,
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// The first sighting, with the best position, the IDs it lacked and
    /// the artist MBIDs of every sighting.
    pub entry: Entry,
    /// Distinct charts (source and country) listing the track.
    pub charts: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    BlockedArtist,
    Catalogued,
    Queued,
    Rejected,
}

/// Catalogue, queue and rejection lookups, filled in by the wiring slice.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait History {
    async fn check(&self, candidate: &Candidate) -> Result<Option<Skip>, FeedError>;
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub budget: u32,
    pub picked: Vec<Candidate>,
    pub skipped: Vec<(Candidate, Skip)>,
}

/// Lowercase alphanumeric words before the first of `cuts`.
fn norm(s: &str, cuts: &[&str]) -> String {
    let lower = s.to_lowercase();
    let end = cuts.iter().filter_map(|c| lower.find(c)).min();
    let words = lower[..end.unwrap_or(lower.len())].split(|c: char| !c.is_alphanumeric());
    let words: Vec<_> = words.filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

const FEAT: [&str; 6] = [" feat.", " feat ", " ft.", " ft ", "(feat", "[feat"];

/// The lowercased title without its guest credit, keeping any version
/// such as `[Live]` after it.
fn drop_guest(title: &str) -> String {
    let lower = title.to_lowercase();
    let at = FEAT.iter().filter_map(|m| lower.find(m)).min();
    let rest = &lower[at.unwrap_or(lower.len())..];
    let end = match rest.as_bytes().first() {
        Some(b'(' | b'[') => rest.find([')', ']']).map_or(rest.len(), |e| e + 1),
        _ => rest.find(['(', '[']).unwrap_or(rest.len()),
    };
    format!("{}{}", &lower[..lower.len() - rest.len()], &rest[end..])
}

/// Exact IDs, then the primary artist and the title without guest credits.
/// Versions such as `(Live)` stay distinct.
fn keys(e: &Entry) -> Vec<String> {
    let artist = norm(&e.artist, &[&FEAT[..], &[",", " & ", " x "]].concat());
    let title = norm(&drop_guest(&e.title), &[]);
    let mut keys = Vec::new();
    keys.extend(e.isrc.as_ref().map(|i| format!("isrc:{i}")));
    keys.extend(e.recording_mbid.as_ref().map(|m| format!("mbid:{m}")));
    if !artist.is_empty() && !title.is_empty() {
        keys.push(format!("name:{artist}\u{0}{title}"));
    }
    keys
}

/// Two sightings with different ISRCs or recording MBIDs never merge.
fn conflict(a: &Entry, b: &Entry) -> bool {
    let differ = |x: &Option<String>, y: &Option<String>| x.is_some() && y.is_some() && x != y;
    differ(&a.isrc, &b.isrc) || differ(&a.recording_mbid, &b.recording_mbid)
}

fn absorb((e, charts): &mut (Entry, Vec<usize>), (f, more): (Entry, Vec<usize>)) {
    e.position = e.position.min(f.position);
    e.isrc = e.isrc.take().or(f.isrc);
    e.recording_mbid = e.recording_mbid.take().or(f.recording_mbid);
    e.release_mbid = e.release_mbid.take().or(f.release_mbid);
    for a in f.artist_mbids {
        if e.artist_mbids.len() < MAX_CREDITS && !e.artist_mbids.contains(&a) {
            e.artist_mbids.push(a);
        }
    }
    charts.extend(more);
    charts.sort_unstable();
    charts.dedup();
}

/// The set's first row; every set is rooted at its smallest index.
fn find(root: &mut [usize], mut i: usize) -> usize {
    while root[i] != i {
        root[i] = root[root[i]];
        i = root[i];
    }
    i
}

/// Merged candidates from enabled charts, best first, ties in input order.
/// Rows sharing a key join one candidate unless their exact IDs differ.
pub fn rank(charts: Vec<Chart>, settings: &Settings) -> Vec<Candidate> {
    let mut seen: Vec<(Source, Option<String>)> = Vec::new();
    let mut rows: Vec<(Entry, Vec<usize>)> = Vec::new();
    for c in charts {
        if !settings.allows(c.source, c.country.as_deref()) {
            continue;
        }
        let id = (c.source, c.country);
        let n = seen.iter().position(|s| *s == id).unwrap_or(seen.len());
        if n == seen.len() {
            seen.push(id);
        }
        let entries = c.entries.into_iter().filter(|e| !keys(e).is_empty());
        rows.extend(entries.map(|e| (e, vec![n])));
    }
    let mut root: Vec<usize> = (0..rows.len()).collect();
    // Per key, one row from each group that conflicts with the others.
    let mut index: HashMap<String, Vec<usize>> = HashMap::new();
    for i in 0..rows.len() {
        for key in keys(&rows[i].0) {
            let earlier = index.entry(key).or_default();
            for &j in earlier.iter() {
                let (a, b) = (find(&mut root, j), find(&mut root, i));
                let (lo, hi) = (a.min(b), a.max(b));
                if lo != hi && !conflict(&rows[lo].0, &rows[hi].0) {
                    root[hi] = lo;
                    let (head, tail) = rows.split_at_mut(hi);
                    absorb(&mut head[lo], std::mem::take(&mut tail[0]));
                }
            }
            if find(&mut root, i) == i {
                earlier.push(i);
            }
        }
    }
    let roots = rows.into_iter().enumerate().filter(|(i, _)| root[*i] == *i);
    let one = |(_, (entry, charts)): (usize, (Entry, Vec<usize>))| Candidate {
        entry,
        charts: charts.len() as u32,
    };
    let mut out: Vec<Candidate> = roots.map(one).collect();
    out.sort_by_key(|c| (c.charts < 2, c.entry.position));
    out
}

/// Picks up to `tracks_per_run`, within what the daily cap leaves after
/// `created_today`, with at most [`MAX_LOOKUPS`] History lookups. Invalid
/// settings are `Malformed`.
pub async fn plan<H: History>(
    candidates: Vec<Candidate>,
    settings: &Settings,
    created_today: u32,
    history: &H,
) -> Result<Plan, FeedError> {
    if settings.validate().is_err() {
        return Err(FeedError::Malformed);
    }
    let cap_left = settings.daily_cap.saturating_sub(created_today);
    let budget = settings.tracks_per_run.min(cap_left);
    let blocked = |c: &Candidate| {
        let artists = &c.entry.artist_mbids;
        artists.iter().any(|a| settings.blocked_artists.contains(a))
    };
    let mut plan = Plan {
        budget,
        ..Plan::default()
    };
    let mut lookups = 0;
    for c in candidates {
        if plan.picked.len() as u32 >= budget || lookups == MAX_LOOKUPS {
            break;
        }
        let skip = match blocked(&c) {
            true => Some(Skip::BlockedArtist),
            false => {
                lookups += 1;
                history.check(&c).await?
            }
        };
        match skip {
            None => plan.picked.push(c),
            Some(skip) => plan.skipped.push((c, skip)),
        }
    }
    Ok(plan)
}
