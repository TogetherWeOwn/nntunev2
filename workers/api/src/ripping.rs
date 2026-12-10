//! Log-only ripping detector (migration 0103).
//!
//! While the `ripping_detector` admin setting is on, the browser media relay
//! writes one `play_signals` row per play: when it began, how many range
//! requests it took, how many of them started past the start of the file, and
//! the network number Cloudflare reports. Nothing here acts on an account. The
//! admin suspects list reads the last seven days, adds the audio the ledger
//! counted for each play, and names the patterns each member shows.
//!
//! Service accounts (TWO Music) never use the browser relay and are skipped
//! by the write as well.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use tokio_postgres::types::Type;

use crate::admin::SettingKey;
use crate::handlers::StoreError;
use crate::postgres::PgQuery;

/// Days of listening the suspects list looks at.
pub const WINDOW_DAYS: u64 = 7;
/// A signal row is deleted this long after its play began.
pub const RETENTION_DAYS: u64 = 30;
/// The signal write gives up after this long. It runs beside the Stream fetch,
/// so while the detector is on it can hold the first byte back by at most this.
pub const SIGNAL_TIMEOUT_MS: u64 = 500;
/// How long an isolate trusts the setting it last read.
const SETTING_REFRESH_SECS: u64 = 60;
/// Rows the suspects read loads at most; `truncated` says when it hit this.
pub const MAX_ROWS: i64 = 50_000;
/// Suspects one answer lists.
pub const MAX_SUSPECTS: usize = 200;

const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// Audio-hours in a UTC day that count as "all day".
const ALL_DAY_SECONDS: u64 = 20 * 3600;
/// Distinct UTC hours with audio that count as round the clock.
const ROUND_THE_CLOCK_HOURS: usize = 20;
/// Consecutive days both day rules need.
const RUN_DAYS: u64 = 3;
const ALBUMS_PER_DAY: usize = 8;
/// A track counts as played whole at this share of its length.
const WHOLE_TRACK_PERCENT: u64 = 95;
const NO_BREAK_SECONDS: u64 = 40 * 3600;
/// A gap this long between two requests of one play counts as a pause.
const PAUSE_MS: i64 = 40_000;
const MIN_TRANSITIONS: usize = 100;
const MAX_GAP_STD_MS: f64 = 50.0;
/// A silence this long ends one run of back-to-back plays.
const RUN_BREAK_MS: u64 = 30 * 60 * 1000;
const MIN_ASN_PLAYS: usize = 10;
const HOSTING_SHARE_PERCENT: usize = 50;

/// Cloud and hosting networks. A member behind a VPN on one of these shows the
/// network pattern alone, which the list marks as weak. Updated by PR.
const HOSTING_ASNS: &[u32] = &[
    8075,   // Microsoft
    12876,  // Scaleway
    14061,  // DigitalOcean
    14618,  // Amazon
    15169,  // Google
    16276,  // OVH
    16509,  // Amazon
    20473,  // Vultr
    24940,  // Hetzner
    31898,  // Oracle Cloud
    36351,  // IBM Cloud
    45102,  // Alibaba Cloud
    51167,  // Contabo
    60781,  // Leaseweb
    63949,  // Akamai Connected Cloud (Linode)
    132203, // Tencent Cloud
    396982, // Google Cloud
];

/// Where the entry hands the runtime's network number to the relay. It is
/// outside the request-header allow-list, so a client cannot supply it.
pub const ASN_HEADER: &str = "x-nntune-client-asn";

/// The first number of a `bytes=N-...` range, or 0 for no range, a suffix
/// range or anything else. A range request that starts past 0 is a seek.
pub fn range_start(range: Option<&str>) -> u64 {
    range
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|rest| rest.split(['-', ',']).next())
        .and_then(|first| first.trim().parse().ok())
        .unwrap_or(0)
}

/// What the relay saw for one request of one play.
pub struct Signal<'a> {
    pub user_id: &'a str,
    pub track_id: &'a str,
    pub play_id: &'a str,
    pub now_ms: u64,
    pub range_start: u64,
    pub asn: Option<u32>,
}

thread_local! {
    /// The setting as this isolate last read it, with the second it was read.
    static SWITCH: Cell<Option<(u64, bool)>> = const { Cell::new(None) };
}

/// Record one request's signal while the setting is on. While it is off the
/// relay pays one query a minute per isolate, which also deletes expired rows,
/// and nothing otherwise. Turning it on takes effect within a minute; turning
/// it off stops writes at once because the write statement checks it too.
pub(crate) async fn record_gated(
    client: &impl PgQuery,
    signal: &Signal<'_>,
) -> Result<(), StoreError> {
    let now_secs = signal.now_ms / 1000;
    let on = match SWITCH.get() {
        Some((read_at, on)) if now_secs.saturating_sub(read_at) < SETTING_REFRESH_SECS => on,
        _ => {
            // A refresh that fails or times out leaves "off" for the minute
            // instead of retrying on every request.
            SWITCH.set(Some((now_secs, false)));
            let on = refresh_on(client, signal.now_ms).await?;
            SWITCH.set(Some((now_secs, on)));
            on
        }
    };
    if on {
        record_on(client, signal).await
    } else {
        Ok(())
    }
}

/// Read the setting and delete up to 100 rows past retention.
async fn refresh_on(client: &impl PgQuery, now_ms: u64) -> Result<bool, StoreError> {
    let key = SettingKey::RippingDetector.as_str();
    let purge_before = purge_before(now_ms)?;
    let row = client
        .query_typed_one(
            "WITH purge AS (
                 DELETE FROM public.play_signals
                 WHERE play_id IN (SELECT play_id FROM public.play_signals
                                   WHERE first_at_ms < $1 LIMIT 100 FOR UPDATE SKIP LOCKED)
             )
             SELECT COALESCE((SELECT value = '1' FROM public.app_settings WHERE key = $2), false)",
            &[(&purge_before, Type::INT8), (&key, Type::TEXT)],
        )
        .await?;
    Ok(row.try_get::<_, bool>(0)?)
}

fn purge_before(now_ms: u64) -> Result<i64, StoreError> {
    let now = i64::try_from(now_ms).map_err(|_| StoreError)?;
    Ok(now.saturating_sub(i64::try_from(RETENTION_DAYS * DAY_MS).unwrap_or(0)))
}

/// Write one request's signal and delete up to 100 rows past retention, in
/// one statement. The write needs the setting on and a member who is not a
/// service account; the clean-up runs either way so turning the setting off
/// still lets old rows go. The clean-up never touches this play's own row.
pub(crate) async fn record_on(
    client: &impl PgQuery,
    signal: &Signal<'_>,
) -> Result<(), StoreError> {
    let key = SettingKey::RippingDetector.as_str();
    let now = i64::try_from(signal.now_ms).map_err(|_| StoreError)?;
    let purge_before = purge_before(signal.now_ms)?;
    let range_start = i64::try_from(signal.range_start).unwrap_or(i64::MAX);
    let asn = signal.asn.and_then(|asn| i32::try_from(asn).ok());
    client
        .execute_typed(
            "WITH purge AS (
                 DELETE FROM public.play_signals
                 WHERE play_id IN (SELECT play_id FROM public.play_signals
                                   WHERE first_at_ms < $7 AND play_id <> $1
                                   LIMIT 100 FOR UPDATE SKIP LOCKED)
             )
             INSERT INTO public.play_signals AS s
                 (play_id, user_id, track_id, first_at_ms, last_at_ms, requests, seeks, pauses, asn)
             SELECT $1, $2, $3, $4, $4, 1, 0, 0, $6
             WHERE COALESCE((SELECT value = '1' FROM public.app_settings WHERE key = $8), false)
               AND NOT EXISTS (SELECT 1 FROM public.service_accounts WHERE user_id = $2)
             ON CONFLICT (play_id) DO UPDATE
             SET last_at_ms = GREATEST(s.last_at_ms, EXCLUDED.last_at_ms),
                 requests = s.requests + 1,
                 seeks = s.seeks + (CASE WHEN $5 > 0 THEN 1 ELSE 0 END),
                 pauses = s.pauses + (CASE WHEN EXCLUDED.last_at_ms - s.last_at_ms > $9 THEN 1 ELSE 0 END)
             WHERE s.user_id = EXCLUDED.user_id",
            &[
                (&signal.play_id, Type::TEXT),
                (&signal.user_id, Type::TEXT),
                (&signal.track_id, Type::TEXT),
                (&now, Type::INT8),
                (&range_start, Type::INT8),
                (&asn, Type::INT4),
                (&purge_before, Type::INT8),
                (&key, Type::TEXT),
                (&PAUSE_MS, Type::INT8),
            ],
        )
        .await?;
    Ok(())
}

/// Where a track sits in its release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumPosition {
    pub release_id: String,
    pub medium_no: u32,
    pub track_no: u32,
    pub release_tracks: u32,
}

/// One play: the relay's signal row and the audio the ledger counted for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaySample {
    pub user_id: String,
    pub track_id: String,
    pub first_at_ms: u64,
    pub seeks: u32,
    pub pauses: u32,
    pub asn: Option<u32>,
    /// Audio delivered for this play, in seconds.
    pub seconds: u32,
    pub duration_ms: Option<u32>,
    pub album: Option<AlbumPosition>,
}

impl PlaySample {
    fn end_ms(&self) -> u64 {
        self.first_at_ms + u64::from(self.seconds) * 1000
    }

    fn played_whole(&self) -> bool {
        self.duration_ms.is_some_and(|duration| {
            duration > 0
                && u64::from(self.seconds) * 1000 * 100 >= u64::from(duration) * WHOLE_TRACK_PERCENT
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Stable name of the pattern.
    pub pattern: &'static str,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Suspect {
    pub user_id: String,
    /// Round-the-clock or all-day listening, or two listening patterns at
    /// once. The network pattern never adds strength: a member on a VPN in a
    /// hosting network is weak unless their listening says otherwise.
    pub strong: bool,
    pub plays: usize,
    pub hours: u32,
    pub findings: Vec<Finding>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Overview {
    pub enabled: bool,
    pub window_days: u64,
    pub truncated: bool,
    pub suspects: Vec<Suspect>,
}

/// The patterns each member's plays show, strongest first. Pure: no clock, no
/// store. `samples` are one window of plays in any order.
pub fn evaluate(samples: &[PlaySample]) -> Vec<Suspect> {
    let mut by_user: BTreeMap<&str, Vec<&PlaySample>> = BTreeMap::new();
    for sample in samples {
        by_user.entry(&sample.user_id).or_default().push(sample);
    }
    let mut suspects = Vec::new();
    for (user_id, mut plays) in by_user {
        plays.sort_by_key(|play| (play.first_at_ms, play.track_id.as_str()));
        let findings: Vec<Finding> = [
            round_the_clock(&plays),
            all_day(&plays),
            sequential_albums(&plays),
            no_breaks(&plays),
            machine_regular(&plays),
            hosting_network(&plays),
        ]
        .into_iter()
        .flatten()
        .collect();
        if findings.is_empty() {
            continue;
        }
        let behaviours = findings
            .iter()
            .filter(|f| f.pattern != "hosting_network")
            .count();
        let strong = behaviours > 1
            || findings
                .iter()
                .any(|f| matches!(f.pattern, "round_the_clock" | "all_day"));
        suspects.push(Suspect {
            user_id: user_id.to_string(),
            strong,
            plays: plays.len(),
            hours: u32::try_from(total_seconds(&plays) / 3600).unwrap_or(u32::MAX),
            findings,
        });
    }
    suspects.sort_by(|a, b| {
        b.strong
            .cmp(&a.strong)
            .then(b.hours.cmp(&a.hours))
            .then_with(|| a.user_id.cmp(&b.user_id))
    });
    suspects.truncate(MAX_SUSPECTS);
    suspects
}

fn total_seconds(plays: &[&PlaySample]) -> u64 {
    plays.iter().map(|play| u64::from(play.seconds)).sum()
}

/// First day that starts a run of `RUN_DAYS` consecutive days in `days`.
fn run_start(days: &BTreeSet<u64>) -> Option<u64> {
    days.iter()
        .copied()
        .find(|day| (1..RUN_DAYS).all(|offset| days.contains(&(day + offset))))
}

fn round_the_clock(plays: &[&PlaySample]) -> Option<Finding> {
    let mut hours: BTreeSet<u64> = BTreeSet::new();
    for play in plays.iter().filter(|play| play.seconds > 0) {
        hours.extend(play.first_at_ms / HOUR_MS..=play.end_ms() / HOUR_MS);
    }
    let mut per_day: BTreeMap<u64, usize> = BTreeMap::new();
    for hour in hours {
        *per_day.entry(hour / 24).or_default() += 1;
    }
    let days = per_day
        .into_iter()
        .filter(|(_, count)| *count >= ROUND_THE_CLOCK_HOURS)
        .map(|(day, _)| day)
        .collect();
    run_start(&days).map(|_| Finding {
        pattern: "round_the_clock",
        detail: format!(
            "audio in {ROUND_THE_CLOCK_HOURS}+ different hours on each of {RUN_DAYS} days in a row"
        ),
    })
}

fn all_day(plays: &[&PlaySample]) -> Option<Finding> {
    let mut per_day: BTreeMap<u64, u64> = BTreeMap::new();
    for play in plays {
        *per_day.entry(play.first_at_ms / DAY_MS).or_default() += u64::from(play.seconds);
    }
    let days = per_day
        .into_iter()
        .filter(|(_, seconds)| *seconds >= ALL_DAY_SECONDS)
        .map(|(day, _)| day)
        .collect();
    run_start(&days).map(|_| Finding {
        pattern: "all_day",
        detail: format!("20+ hours of audio a day on each of {RUN_DAYS} days in a row"),
    })
}

fn sequential_albums(plays: &[&PlaySample]) -> Option<Finding> {
    let mut releases: BTreeMap<(u64, &str), Vec<&PlaySample>> = BTreeMap::new();
    for play in plays.iter().filter(|play| play.played_whole()) {
        if let Some(album) = &play.album {
            releases
                .entry((play.first_at_ms / DAY_MS, album.release_id.as_str()))
                .or_default()
                .push(play);
        }
    }
    let mut per_day: BTreeMap<u64, usize> = BTreeMap::new();
    for ((day, _), album_plays) in &releases {
        if whole_album_in_order(album_plays) {
            *per_day.entry(*day).or_default() += 1;
        }
    }
    let best = per_day.into_values().max().unwrap_or(0);
    (best >= ALBUMS_PER_DAY).then(|| Finding {
        pattern: "sequential_albums",
        detail: format!("{best} whole albums played start to finish in one day"),
    })
}

/// `plays` are one release's whole-played tracks in time order: they cover
/// every track of the release once, in release order.
fn whole_album_in_order(plays: &[&PlaySample]) -> bool {
    let positions: Vec<&AlbumPosition> = plays
        .iter()
        .filter_map(|play| play.album.as_ref())
        .collect();
    let Some(first) = positions.first() else {
        return false;
    };
    u32::try_from(positions.len()).ok() == Some(first.release_tracks)
        && positions.windows(2).all(|pair| {
            (pair[0].medium_no, pair[0].track_no) < (pair[1].medium_no, pair[1].track_no)
        })
}

fn no_breaks(plays: &[&PlaySample]) -> Option<Finding> {
    if total_seconds(plays) < NO_BREAK_SECONDS {
        return None;
    }
    let tracks: BTreeSet<&str> = plays.iter().map(|play| play.track_id.as_str()).collect();
    let breaks: u64 = plays
        .iter()
        .map(|play| u64::from(play.seeks) + u64::from(play.pauses))
        .sum();
    (tracks.len() == plays.len() && breaks == 0).then(|| Finding {
        pattern: "no_breaks",
        detail: format!(
            "{}+ hours with no repeated track, no seek and no pause",
            NO_BREAK_SECONDS / 3600
        ),
    })
}

fn machine_regular(plays: &[&PlaySample]) -> Option<Finding> {
    let mut runs: Vec<Vec<f64>> = vec![Vec::new()];
    for pair in plays.windows(2) {
        let gap = pair[1].first_at_ms - pair[0].first_at_ms;
        if gap > RUN_BREAK_MS {
            runs.push(Vec::new());
        } else if let Some(run) = runs.last_mut() {
            run.push(gap as f64);
        }
    }
    runs.iter()
        .filter(|gaps| gaps.len() >= MIN_TRANSITIONS)
        .find_map(|gaps| {
            let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
            let variance =
                gaps.iter().map(|gap| (gap - mean).powi(2)).sum::<f64>() / gaps.len() as f64;
            let std = variance.sqrt();
            (std < MAX_GAP_STD_MS).then(|| Finding {
                pattern: "machine_regular",
                detail: format!(
                    "{} track starts in one run, spaced within {std:.0} ms of even",
                    gaps.len() + 1
                ),
            })
        })
}

fn hosting_network(plays: &[&PlaySample]) -> Option<Finding> {
    let known: Vec<u32> = plays.iter().filter_map(|play| play.asn).collect();
    if known.len() < MIN_ASN_PLAYS {
        return None;
    }
    let hosted = known
        .iter()
        .filter(|asn| HOSTING_ASNS.contains(asn))
        .count();
    (hosted * 100 >= known.len() * HOSTING_SHARE_PERCENT).then(|| Finding {
        pattern: "hosting_network",
        detail: format!(
            "{hosted} of {} plays came from cloud or hosting networks",
            known.len()
        ),
    })
}

/// The last `WINDOW_DAYS` of plays before `now_ms`, newest first, with the
/// audio the ledger counted and each track's place in its release.
pub(crate) async fn overview_on(
    client: &impl PgQuery,
    now_ms: u64,
) -> Result<Overview, StoreError> {
    let key = SettingKey::RippingDetector.as_str();
    let since =
        i64::try_from(now_ms.saturating_sub(WINDOW_DAYS * DAY_MS)).map_err(|_| StoreError)?;
    let limit = MAX_ROWS + 1;
    let rows = client
        .query_typed(
            r#"SELECT s.user_id, s.track_id, s.first_at_ms, s.seeks, s.pauses, s.asn,
                      COALESCE(l.stream_seconds, 0) AS seconds, t.duration_ms,
                      t.release_id::text AS release_id, t.medium_no, t.track_no,
                      (SELECT count(*) FROM public.tracks r WHERE r.release_id = t.release_id)
                          AS release_tracks,
                      COALESCE((SELECT value = '1' FROM public.app_settings WHERE key = $3), false)
                          AS enabled
               FROM public.play_signals s
               LEFT JOIN public.stream_play_ledger l
                      ON l.idempotency_key = 'play:' || s.user_id || ':' || s.track_id || ':' || s.play_id
               LEFT JOIN LATERAL (
                   SELECT CASE WHEN s.track_id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                               THEN s.track_id::uuid END AS wanted
               ) w ON TRUE
               LEFT JOIN LATERAL (
                   SELECT * FROM public.tracks t
                   WHERE t.id = w.wanted OR t.mbid = w.wanted
                   ORDER BY (t.id = w.wanted) DESC, t.id LIMIT 1
               ) t ON TRUE
               WHERE s.first_at_ms >= $1
               ORDER BY s.first_at_ms DESC
               LIMIT $2"#,
            &[
                (&since, Type::INT8),
                (&limit, Type::INT8),
                (&key, Type::TEXT),
            ],
        )
        .await?;
    let truncated = i64::try_from(rows.len()).map_err(|_| StoreError)? > MAX_ROWS;
    let enabled = match rows.first() {
        Some(row) => row.try_get("enabled")?,
        None => setting_on(client).await?,
    };
    let mut samples = Vec::with_capacity(rows.len());
    for row in rows.iter().take(usize::try_from(MAX_ROWS).unwrap_or(0)) {
        let release_id: Option<String> = row.try_get("release_id")?;
        let medium_no: Option<i32> = row.try_get("medium_no")?;
        let track_no: Option<i32> = row.try_get("track_no")?;
        let release_tracks: Option<i64> = row.try_get("release_tracks")?;
        let album = match (release_id, medium_no, track_no, release_tracks) {
            (Some(release_id), Some(medium), Some(track), Some(count)) => Some(AlbumPosition {
                release_id,
                medium_no: u32::try_from(medium).map_err(|_| StoreError)?,
                track_no: u32::try_from(track).map_err(|_| StoreError)?,
                release_tracks: u32::try_from(count).map_err(|_| StoreError)?,
            }),
            _ => None,
        };
        samples.push(PlaySample {
            user_id: row.try_get("user_id")?,
            track_id: row.try_get("track_id")?,
            first_at_ms: u64::try_from(row.try_get::<_, i64>("first_at_ms")?)
                .map_err(|_| StoreError)?,
            seeks: u32::try_from(row.try_get::<_, i32>("seeks")?).map_err(|_| StoreError)?,
            pauses: u32::try_from(row.try_get::<_, i32>("pauses")?).map_err(|_| StoreError)?,
            asn: row
                .try_get::<_, Option<i32>>("asn")?
                .and_then(|asn| u32::try_from(asn).ok()),
            seconds: u32::try_from(row.try_get::<_, i32>("seconds")?).map_err(|_| StoreError)?,
            duration_ms: row
                .try_get::<_, Option<i32>>("duration_ms")?
                .and_then(|duration| u32::try_from(duration).ok()),
            album,
        });
    }
    Ok(Overview {
        enabled,
        window_days: WINDOW_DAYS,
        truncated,
        suspects: evaluate(&samples),
    })
}

async fn setting_on(client: &impl PgQuery) -> Result<bool, StoreError> {
    let key = SettingKey::RippingDetector.as_str();
    let row = client
        .query_typed_one(
            "SELECT COALESCE((SELECT value = '1' FROM public.app_settings WHERE key = $1), false)",
            &[(&key, Type::TEXT)],
        )
        .await?;
    Ok(row.try_get::<_, bool>(0)?)
}

#[cfg(test)]
mod tests;
