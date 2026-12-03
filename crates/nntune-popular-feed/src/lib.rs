//! Popular-tracks auto-feed (queue row 161p): a deterministic scheduled
//! job that finds popular recordings the catalogue lacks and adds them to
//! the missing-track request queue as `auto-popular`, below human requests.
//!
//! Matching is exact on MusicBrainz IDs; entries without a recording MBID
//! are skipped. Dormant: [`FeedSettings::default`] is off, and a live run
//! with the feed off fetches and enqueues nothing. A dry run works while
//! the feed is off and only lists what a live run would enqueue.

pub mod client;
pub mod listenbrainz;
#[cfg(test)]
mod tests;

use client::{Cache, Client, Range, Transport};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedSource {
    SitewideWeek,
    SitewideMonth,
    /// Top recordings of artists already in the library.
    LibraryArtists,
}

/// Super-admin settings; the defaults are inert.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FeedSettings {
    pub enabled: bool,
    pub sources: Vec<FeedSource>,
    pub tracks_per_run: u32,
    /// Auto-popular enqueues per UTC day, across runs.
    pub daily_cap: u32,
    /// Request the whole release when the entry names one.
    pub full_album: bool,
    /// Library artists read per run for [`FeedSource::LibraryArtists`].
    pub artists_per_run: u32,
    pub blocked_artists: Vec<String>,
    /// MusicBrainz genre MBIDs; see [`listenbrainz`] for the licence rule.
    /// Applies only to sources that carry genres (library artists).
    pub blocked_genres: Vec<String>,
}

impl Default for FeedSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            sources: vec![FeedSource::SitewideWeek],
            tracks_per_run: 5,
            daily_cap: 25,
            full_album: false,
            artists_per_run: 3,
            blocked_artists: Vec::new(),
            blocked_genres: Vec::new(),
        }
    }
}

const MAX_BLOCKLIST: usize = 500;

impl FeedSettings {
    pub fn validate(&self) -> Result<(), &'static str> {
        let mut seen = std::collections::HashSet::new();
        if self.sources.is_empty() || !self.sources.iter().all(|s| seen.insert(s)) {
            return Err("sources");
        }
        if !(1..=50).contains(&self.tracks_per_run) {
            return Err("tracks_per_run");
        }
        if !(1..=200).contains(&self.daily_cap) {
            return Err("daily_cap");
        }
        if self.artists_per_run > 20 {
            return Err("artists_per_run");
        }
        for (name, list) in [
            ("blocked_artists", &self.blocked_artists),
            ("blocked_genres", &self.blocked_genres),
        ] {
            if list.len() > MAX_BLOCKLIST || !list.iter().all(|m| is_mbid(m)) {
                return Err(name);
            }
        }
        Ok(())
    }
}

/// Lowercase hyphenated UUID, the only MBID form the feed accepts.
pub fn is_mbid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// One popular recording, CC0 fields only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub recording_mbid: String,
    pub release_mbid: Option<String>,
    pub artist_mbids: Vec<String>,
    pub listen_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(tag = "kind", content = "mbid", rename_all = "snake_case")]
pub enum Target {
    Recording(String),
    Release(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedError {
    Transport,
    Upstream(u16),
    RateLimited,
    Malformed,
    Store,
}

/// Catalogue and queue reads plus the enqueue seam (161q queue).
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait FeedStore {
    async fn in_catalogue(&self, recording_mbid: &str) -> Result<bool, FeedError>;
    /// Any queue job or request on this target in any state, including
    /// rejected or declined ones.
    async fn already_requested(&self, target: &Target) -> Result<bool, FeedError>;
    /// Library artist MBIDs in a stable order, starting at `offset`
    /// modulo the artist count.
    async fn library_artists(&self, limit: u32, offset: u64) -> Result<Vec<String>, FeedError>;
    async fn auto_enqueued_since(&self, since: i64) -> Result<u32, FeedError>;
    /// `false` when the queue already holds the target.
    async fn enqueue(&self, target: &Target) -> Result<bool, FeedError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    DryRun,
    Live,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Planned {
    pub target: Target,
    pub recording_mbid: String,
    pub source: FeedSource,
    pub listen_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Skips {
    pub duplicate: u32,
    pub blocked_artist: u32,
    pub in_catalogue: u32,
    pub already_requested: u32,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Enqueued (live) or would be enqueued (dry run), in order.
    pub planned: Vec<Planned>,
    pub skips: Skips,
    pub budget: u32,
    pub requests_sent: u32,
    pub source_errors: Vec<(FeedSource, FeedError)>,
}

const DAY_SECS: i64 = 86_400;

/// One feed run at `now` (Unix seconds). Store errors abort the run; a
/// source error is reported and the remaining sources still run, except
/// after rate limiting, which ends fetching for this run.
pub async fn run<T: Transport, C: Cache, S: FeedStore>(
    settings: &FeedSettings,
    transport: &T,
    cache: &C,
    store: &S,
    mode: Mode,
    now: i64,
) -> Result<Report, FeedError> {
    let mut report = Report::default();
    if mode == Mode::Live && !settings.enabled {
        return Ok(report);
    }
    let used = store
        .auto_enqueued_since(now - now.rem_euclid(DAY_SECS))
        .await?;
    report.budget = settings
        .tracks_per_run
        .min(settings.daily_cap.saturating_sub(used));
    if report.budget == 0 {
        return Ok(report);
    }
    let mut client = Client::new(transport, cache);
    let mut candidates = Vec::new();
    for &source in &settings.sources {
        let fetched = fetch_source(settings, &mut client, store, source, report.budget, now).await;
        match fetched {
            Ok(list) => candidates.extend(list.into_iter().map(|e| (source, e))),
            Err(FeedError::Store) => return Err(FeedError::Store),
            Err(e) => {
                let stop = e == FeedError::RateLimited;
                report.source_errors.push((source, e));
                if stop {
                    break;
                }
            }
        }
    }
    report.requests_sent = client.requests_sent();
    let mut seen = std::collections::HashSet::new();
    for (source, entry) in candidates {
        if report.planned.len() as u32 >= report.budget {
            break;
        }
        let target = match (&entry.release_mbid, settings.full_album) {
            (Some(release), true) => Target::Release(release.clone()),
            _ => Target::Recording(entry.recording_mbid.clone()),
        };
        let recording = Target::Recording(entry.recording_mbid.clone());
        let skips = &mut report.skips;
        if entry
            .artist_mbids
            .iter()
            .any(|a| settings.blocked_artists.contains(a))
        {
            skips.blocked_artist += 1;
            continue;
        }
        let fresh_recording = seen.insert(recording.clone());
        if !fresh_recording || (target != recording && !seen.insert(target.clone())) {
            skips.duplicate += 1;
            continue;
        }
        if store.in_catalogue(&entry.recording_mbid).await? {
            skips.in_catalogue += 1;
            continue;
        }
        if store.already_requested(&recording).await?
            || (target != recording && store.already_requested(&target).await?)
            || (mode == Mode::Live && !store.enqueue(&target).await?)
        {
            skips.already_requested += 1;
            continue;
        }
        report.planned.push(Planned {
            target,
            recording_mbid: entry.recording_mbid,
            source,
            listen_count: entry.listen_count,
        });
    }
    Ok(report)
}

async fn fetch_source<T: Transport, C: Cache, S: FeedStore>(
    settings: &FeedSettings,
    client: &mut Client<'_, T, C>,
    store: &S,
    source: FeedSource,
    budget: u32,
    now: i64,
) -> Result<Vec<Entry>, FeedError> {
    // Over-fetch so catalogue and queue skips still leave a full run.
    let count = budget * 4;
    match source {
        FeedSource::SitewideWeek => client.sitewide(Range::Week, count).await,
        FeedSource::SitewideMonth => client.sitewide(Range::Month, count).await,
        FeedSource::LibraryArtists => {
            let limit = settings.artists_per_run;
            let offset = (now.div_euclid(DAY_SECS) as u64).wrapping_mul(u64::from(limit));
            let mut out = Vec::new();
            for artist in store.library_artists(limit, offset).await? {
                out.extend(client.artist_top(&artist, &settings.blocked_genres).await?);
            }
            Ok(out)
        }
    }
}
