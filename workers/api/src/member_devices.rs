use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::handlers::StoreError;
use crate::ledger::{is_valid_key_field, MAX_TRACK_ID_LEN};
use crate::playback::Reported;
use crate::postgres::PgQuery;
use tokio_postgres::types::Type;

pub const MAX_DEVICE_ID_LEN: usize = 128;
const MAX_LABEL_CHARS: usize = 40;
/// The longest playlist a member can keep (member_library.rs): a queue played from one moves whole.
pub const MAX_QUEUE: usize = 2000;
const MAX_QUEUE_REV_LEN: usize = 64;
pub const BUSY_POLL_MS: u64 = 2_000;
pub const IDLE_POLL_MS: u64 = 15_000;

/// Serde also reads positional arrays into a struct; a body must be an object.
fn is_object(body: &[u8]) -> bool {
    body.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{')
}

pub fn valid_device_id(id: &str) -> bool {
    is_valid_key_field(id, MAX_DEVICE_ID_LEN)
}

fn valid_track_id(id: &str) -> bool {
    is_valid_key_field(id, MAX_TRACK_ID_LEN)
}

fn valid_queue(ids: &[String]) -> bool {
    ids.len() <= MAX_QUEUE && ids.iter().all(|id| valid_track_id(id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Desktop,
    Phone,
    Tablet,
}

impl DeviceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Phone => "phone",
            Self::Tablet => "tablet",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "desktop" => Some(Self::Desktop),
            "phone" => Some(Self::Phone),
            "tablet" => Some(Self::Tablet),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceState {
    pub track_id: Option<String>,
    pub position_ms: Option<i32>,
    pub paused: bool,
    pub volume: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sync {
    pub device_id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub state: Option<DeviceState>,
    pub queue: Option<DeviceQueue>,
    pub queue_of: Option<String>,
    pub pending_rev: Option<&'static str>,
    pub accepted: Option<i64>,
    pub heard: Option<i64>,
    /// How often this page has signed off. A sign-off that arrives late says nothing about a later visit.
    pub visit: u32,
    /// It knows of another page, so it stops by itself before the API counts it out.
    pub bounded: bool,
}

/// A device's remaining queue, from its current entry on. `rev` is the device's own name for this exact list;
/// it comes back on every sync so the device sends the list again only when the stored copy differs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceQueue {
    pub rev: String,
    pub ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncBody {
    device_id: String,
    label: String,
    kind: DeviceKind,
    state: Option<StateBody>,
    queue: Option<DeviceQueue>,
    queue_of: Option<String>,
    #[serde(default)]
    coordinated: bool,
    queue_version: Option<u8>,
    accepted: Option<i64>,
    heard: Option<i64>,
    #[serde(default)]
    visit: u32,
    #[serde(default)]
    bounded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateBody {
    track_id: Option<String>,
    position_ms: i32,
    paused: bool,
    volume: u8,
}

impl StateBody {
    fn valid(self) -> Option<DeviceState> {
        let known = self.track_id.as_deref().is_none_or(valid_track_id);
        (known && self.position_ms >= 0 && self.volume <= 100).then(|| DeviceState {
            position_ms: self.track_id.as_ref().map(|_| self.position_ms),
            track_id: self.track_id,
            paused: self.paused,
            volume: self.volume,
        })
    }
}

fn valid_label(raw: &str) -> Option<&str> {
    let label = raw.trim();
    (!label.is_empty()
        && label.chars().count() <= MAX_LABEL_CHARS
        && !label.chars().any(char::is_control))
    .then_some(label)
}

/// What a page whose device syncs fail says on the start route instead. It has no song when the API does not hold its queue.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unsynced {
    label: String,
    kind: DeviceKind,
    state: StateBody,
    #[serde(default)]
    bounded: bool,
}

impl Unsynced {
    pub fn plays(&self) -> bool {
        !self.state.paused
    }
}

impl Sync {
    pub fn parse(body: &[u8]) -> Option<Self> {
        if !is_object(body) {
            return None;
        }
        let body: SyncBody = serde_json::from_slice(body).ok()?;
        if !valid_device_id(&body.device_id) {
            return None;
        }
        let label = valid_label(&body.label)?;
        let state = match body.state {
            None => None,
            Some(state) => Some(state.valid()?),
        };
        let (prefix, pending_rev) = match (body.coordinated, body.accepted, body.queue_version) {
            (true, Some(0..), Some(5)) => (Some("q5-"), Some("q5-pending")),
            (true, Some(0..), None) => (Some("q4-"), Some("q4-pending")),
            (true, None, None) => (Some("q3-"), Some("q3-pending")),
            (false, None, None) => (None, None),
            _ => return None,
        };
        if body.queue.as_ref().is_some_and(|queue| {
            let version = ["q3-", "q4-", "q5-"]
                .into_iter()
                .find(|p| queue.rev.starts_with(p));
            version != prefix
                || !is_valid_key_field(&queue.rev, MAX_QUEUE_REV_LEN)
                || !valid_queue(&queue.ids)
        }) || body
            .queue_of
            .as_deref()
            .is_some_and(|id| !valid_device_id(id))
            || body
                .heard
                .is_some_and(|seq| seq < 0 || body.queue_version != Some(5))
        {
            return None;
        }
        Some(Self {
            device_id: body.device_id,
            label: label.to_owned(),
            kind: body.kind,
            state,
            queue: body.queue,
            queue_of: body.queue_of,
            pending_rev,
            accepted: body.accepted,
            heard: body.heard,
            visit: body.visit,
            bounded: body.bounded,
        })
    }

    /// The newest handoff this report can answer with silence: none while it plays, and unknown (`None`) from a
    /// player that does not say what it had heard.
    pub fn answers(&self) -> Option<i64> {
        let silent = self.state.as_ref().is_some_and(|state| state.paused);
        self.heard.map(|heard| if silent { heard } else { -1 })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateView {
    pub track_id: Option<String>,
    pub position_ms: Option<i32>,
    pub paused: bool,
    pub volume: i32,
    pub state_ago_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceView {
    pub device_id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub is_self: bool,
    pub state: Option<StateView>,
    pub seen_ago_ms: i64,
    pub queue_rev: Option<String>,
    /// Only for the device a sync named in `queue_of`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCommand {
    pub id: i64,
    pub kind: String,
    pub args: Value,
    /// The handoff this start answers; a device ignores one older than the newest it has seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<i64>,
}

/// The member's newest handoff, on every sync: a device that is not its destination stops any start it has not made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HandoffView {
    pub seq: i64,
    pub source: String,
    pub pending: bool,
    pub accepted: bool,
    pub destination: String,
    /// The newest handoff this reply settles for its device: one that moves playback elsewhere, or whose start has gone
    /// out. The device's next sync repeats it, so a "paused" from before it knew is told from an answer.
    pub heard: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReply {
    pub devices: Vec<DeviceView>,
    pub commands: Vec<PendingCommand>,
    pub handoff: Option<HandoffView>,
    pub beside: Beside,
    /// How many devices may play at once. It is 1 for a device without another one beside it, where nothing depends on it.
    pub max_streams: u32,
}

/// What a device needs to know of the member's pages from other versions. None of them is listed: they cannot read this
/// device's queue, nor take part in its handoffs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Beside {
    /// Another page is there, or this device's row still says so.
    pub any: bool,
    /// How long ago an older page last said that it plays, for a page of the newest version.
    pub older_ago_ms: Option<i64>,
    /// This page is an older one, and a newer one plays or is about to.
    pub outdated: bool,
    /// A start for another device is on its way, and the pause for this one with it.
    pub yielding: bool,
    pub solo: Option<Box<Solo>>,
}

/// Another device that played alone when it was last heard of. It may still sound out of reach, for as long as it has
/// something to play. One that has missed its sync, which comes every 15 s, goes before one that has not: whoever is in
/// reach is asked to pause, and nobody who plays should stop for a start that waits for another device anyway.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Solo {
    pub device_id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub seen_ago_ms: i64,
    /// How many of them have missed their sync.
    #[serde(default, skip_serializing)]
    pub lost: u32,
}

fn solo(row: &tokio_postgres::Row) -> Result<Option<Solo>, StoreError> {
    row.try_get::<_, Option<String>>("solo")
        .map_err(|_| StoreError)?
        .map(|text| serde_json::from_str(&text).map_err(|_| StoreError))
        .transpose()
}

impl Beside {
    /// With room for more than one device, the start route refuses the page that is too much, and nobody is stopped for one
    /// that is not. A start waits for a lost device only when lost ones fill the plan.
    pub fn for_plan(&mut self, max_streams: u32) {
        if max_streams > 1 {
            self.outdated = false;
            self.solo.take_if(|solo| solo.lost < max_streams);
        }
    }

    pub fn pause(&self, paused: bool) -> Option<PendingCommand> {
        (self.outdated && !paused).then(|| PendingCommand {
            id: 0,
            kind: Command::Pause.kind().to_owned(),
            args: serde_json::json!({}),
            handoff: None,
        })
    }
}

/// The default for a device that is not live, such as a page that has not synced yet.
pub async fn beside(db: &impl PgQuery, user: &str, device: &str) -> Result<Beside, StoreError> {
    let row = db
        .query_typed_opt(BESIDE_SQL, &[(&user, Type::TEXT), (&device, Type::TEXT)])
        .await
        .map_err(|_| StoreError)?;
    let Some(row) = row else {
        return Ok(Beside::default());
    };
    Ok(Beside {
        any: row.try_get("any").map_err(|_| StoreError)?,
        older_ago_ms: row.try_get("older_ago_ms").map_err(|_| StoreError)?,
        outdated: row.try_get("outdated").map_err(|_| StoreError)?,
        yielding: row.try_get("yielding").map_err(|_| StoreError)?,
        solo: solo(&row)?.map(Box::new),
    })
}

/// One of the member's sessions, as far as the API knows: a device, a name in `member_away`, or a play without either.
#[derive(Debug, Clone)]
struct Session {
    id: String,
    /// It may sound now.
    plays: bool,
    /// It holds a live lease.
    leased: bool,
    /// It is a device that can still answer.
    listed: bool,
    /// It played alone and has missed its sync.
    lost: bool,
    /// A handoff starts it: `false` while that one still waits, `true` once the start is on its way.
    starting: Option<bool>,
    /// The limit that this handoff made room under, if it was more than one device.
    max_streams: Option<u32>,
}

/// The member's sessions, the one that is to stop first at the front.
#[derive(Debug, Clone, Default)]
pub struct Sounding(Vec<Session>);

impl Sounding {
    /// For the choice of a slot for `session`.
    pub fn reported(&self, session: &str) -> Reported {
        let busy =
            |other: &&Session| other.plays || other.id != session && other.starting.is_some();
        let unleased = self
            .0
            .iter()
            .filter(|other| !other.leased && other.id != session);
        Reported {
            silent: self
                .0
                .iter()
                .filter(|other| other.leased && !busy(other))
                .map(|other| other.id.clone())
                .collect(),
            unleased: u32::try_from(unleased.filter(busy).count()).unwrap_or(u32::MAX),
        }
    }

    /// The API has made room for `session` and told it to start.
    pub fn turn(&self, session: &str) -> bool {
        self.0
            .iter()
            .any(|own| own.id == session && own.starting == Some(true))
    }

    /// The API made that room under a higher limit, so it has not asked every device to stop that is too much now.
    pub fn outdated(&self, session: &str, max_streams: u32) -> bool {
        self.turn(session)
            && self.0.iter().any(|own| {
                own.id == session && own.max_streams.is_some_and(|then| then > max_streams)
            })
    }

    /// `session` plays on a lease, and so does another one. Where one device may play, that is left from a higher limit.
    pub fn shares(&self, session: &str) -> bool {
        let mut playing = self.0.iter().filter(|other| other.leased && other.plays);
        playing.clone().any(|own| own.id == session) && playing.any(|other| other.id != session)
    }

    /// Who stops for a start on `destination`, beside the `source` of a move: as many as the plan is over, and nobody else.
    /// A name in `member_away` can only be waited for (`holds`).
    pub fn yielding(
        &self,
        destination: &str,
        source: Option<&str>,
        holds: bool,
        max_streams: u32,
    ) -> Vec<String> {
        let others: Vec<&Session> = self
            .0
            .iter()
            .filter(|other| other.id != destination && Some(other.id.as_str()) != source)
            .filter(|other| other.plays || other.starting == Some(true))
            .collect();
        let over = (others.len() + 1).saturating_sub(max_streams as usize);
        others
            .iter()
            .filter(|other| other.listed || other.lost && holds)
            .take(over)
            .map(|other| other.id.clone())
            .collect()
    }

    /// The device whose start a newer request replaces.
    pub fn waiting(&self) -> Option<&str> {
        self.0
            .iter()
            .find(|other| other.starting == Some(false) && !other.plays)
            .map(|other| other.id.as_str())
    }
}

/// Read under the account lock by whoever acts on it.
pub async fn sounding(db: &impl PgQuery, user: &str, now: u64) -> Result<Sounding, StoreError> {
    let now = i64::try_from(now).map_err(|_| StoreError)?;
    db.query_typed(SOUNDING_SQL, &[(&user, Type::TEXT), (&now, Type::INT8)])
        .await
        .and_then(|rows| {
            rows.iter()
                .map(|row| {
                    Ok(Session {
                        id: row.try_get("id")?,
                        plays: row.try_get("plays")?,
                        leased: row.try_get("leased")?,
                        listed: row.try_get("listed")?,
                        lost: row.try_get("lost")?,
                        starting: row.try_get("starting")?,
                        max_streams: row
                            .try_get::<_, Option<i32>>("max_streams")?
                            .and_then(|streams| u32::try_from(streams).ok()),
                    })
                })
                .collect::<Result<_, _>>()
        })
        .map(Sounding)
        .map_err(|_| StoreError)
}

pub async fn stop_others(
    db: &impl PgQuery,
    user: &str,
    device: &str,
    visit: u32,
    yielding: Option<&[String]>,
) -> Result<(bool, Option<Solo>), StoreError> {
    let row = db
        .query_typed_one(
            STOP_OTHERS_SQL,
            &[
                (&user, Type::TEXT),
                (&device, Type::TEXT),
                (&i64::from(visit), Type::INT8),
                (&yielding, Type::TEXT_ARRAY),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    Ok((row.try_get("playing").map_err(|_| StoreError)?, solo(&row)?))
}

/// Whether this device has to stop, because another one or the member asked it to. `None` for a report that is not valid.
pub async fn unsynced(
    db: &impl PgQuery,
    user: &str,
    account_session: &str,
    device: &str,
    visit: u32,
    report: &Unsynced,
) -> Result<Option<bool>, StoreError> {
    let (true, Some(label), Some(state)) = (
        valid_device_id(device),
        valid_label(&report.label),
        report.state.clone().valid(),
    ) else {
        return Ok(None);
    };
    db.query_typed_one(
        UNSYNCED_SQL,
        &[
            (&user, Type::TEXT),
            (&device, Type::TEXT),
            (&label, Type::TEXT),
            (&report.kind.as_str(), Type::TEXT),
            (&state.track_id, Type::TEXT),
            (&state.position_ms, Type::INT4),
            (&state.paused, Type::BOOL),
            (&i16::from(state.volume), Type::INT2),
            (&i64::from(visit), Type::INT8),
            (&!report.bounded, Type::BOOL),
            (&account_session, Type::TEXT),
        ],
    )
    .await
    .and_then(|row| row.try_get("stop"))
    .map(Some)
    .map_err(|_| StoreError)
}

impl SyncReply {
    pub fn poll_hint_ms(&self) -> u64 {
        if self.beside.any || self.devices.iter().any(|device| !device.is_self) {
            BUSY_POLL_MS
        } else {
            IDLE_POLL_MS
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    Synced(SyncReply),
    Throttled,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub track_id: String,
    pub position_ms: i32,
    pub paused: bool,
    pub queue: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Play,
    Pause,
    Next,
    Previous,
    Volume { level: u8 },
    Transfer(Transfer),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandBody {
    kind: String,
    args: Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VolumeArgs {
    level: u8,
}

impl Command {
    pub fn parse(body: &[u8]) -> Option<Self> {
        if !is_object(body) {
            return None;
        }
        let body: CommandBody = serde_json::from_slice(body).ok()?;
        let args = body
            .args
            .unwrap_or_else(|| Value::Object(Default::default()));
        let no_args = || args.as_object().is_some_and(|map| map.is_empty());
        match body.kind.as_str() {
            "play" => no_args().then_some(Self::Play),
            "pause" => no_args().then_some(Self::Pause),
            "next" => no_args().then_some(Self::Next),
            "previous" => no_args().then_some(Self::Previous),
            "volume" => {
                let volume: VolumeArgs = serde_json::from_value(args).ok()?;
                (volume.level <= 100).then_some(Self::Volume {
                    level: volume.level,
                })
            }
            "transfer" => {
                let transfer: Transfer = serde_json::from_value(args).ok()?;
                (valid_track_id(&transfer.track_id)
                    && transfer.position_ms >= 0
                    && valid_queue(&transfer.queue))
                .then_some(Self::Transfer(transfer))
            }
            _ => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Next => "next",
            Self::Previous => "previous",
            Self::Volume { .. } => "volume",
            Self::Transfer(_) => "transfer",
        }
    }

    pub fn args_json(&self) -> String {
        match self {
            Self::Volume { level } => serde_json::json!({"level": level}).to_string(),
            Self::Transfer(transfer) => {
                serde_json::to_string(transfer).unwrap_or_else(|_| "{}".to_owned())
            }
            _ => "{}".to_owned(),
        }
    }
}

/// A request to move the member's playback to one device: `from` is the device whose track, place and queue it takes,
/// and is the destination itself to resume there. `after` makes it a fallback: it applies only while handoff `after` is
/// the member's newest and has started nothing, so it can never undo a move that went out or replace a later one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    pub from: String,
    pub after: Option<i64>,
    /// This device is pushing its own selection, even if an earlier handoff took its previous one elsewhere.
    pub local: bool,
    /// A missing confirmation needs independent evidence before replacing a play.
    #[serde(default)]
    pub displaced: bool,
    /// The peer to which this device last supplied a queue, even across a local resume there.
    pub follow: Option<String>,
    /// What to do about a device that played alone when it was last heard of. Without it that device counts as silent
    /// after 45 s, as for a member who chose to start although it may still sound.
    pub solo: Option<SoloRule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SoloRule {
    /// Nothing starts until it says that it is silent.
    Wait,
    /// The member no longer wants the start that `after` names.
    Cancel,
}

impl Handoff {
    pub fn parse(body: &[u8]) -> Option<Self> {
        if !is_object(body) {
            return None;
        }
        let handoff: Self = serde_json::from_slice(body).ok()?;
        (valid_device_id(&handoff.from)
            && handoff.follow.as_deref().is_none_or(valid_device_id)
            && handoff.after.is_none_or(|after| after > 0)
            && (handoff.solo != Some(SoloRule::Cancel) || handoff.after.is_some()))
        .then_some(handoff)
    }
}

/// What a page says as it leaves: which visit ends. An older page sends nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignOff {
    pub visit: Option<u32>,
}

impl SignOff {
    pub fn parse(body: &[u8]) -> Option<Self> {
        if body.is_empty() {
            return Some(Self::default());
        }
        is_object(body)
            .then(|| serde_json::from_slice(body).ok())
            .flatten()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffOutcome {
    Accepted(i64),
    /// The destination or `from` is not a live device of the member, or `from` has no track.
    Unknown,
    /// `after` is no longer the newest handoff, or has already gone out.
    Superseded,
}

/// What a handoff's destination is told once every device it waits on has paused: the source's track, place and
/// queue, or to play on when it is its own source.
pub fn delivered_command(
    seq: i64,
    resume: bool,
    displaced: bool,
    track_id: Option<String>,
    position_ms: Option<i32>,
    queue: Option<Vec<String>>,
) -> Option<PendingCommand> {
    let (kind, args) = if resume {
        (
            "play",
            if displaced {
                serde_json::json!({"displaced":true})
            } else {
                serde_json::json!({})
            },
        )
    } else {
        let track_id = track_id?;
        // With no stored queue the destination plays on from its own copy, or the one track.
        let queue = queue.unwrap_or_default();
        let transfer = Transfer {
            position_ms: position_ms.unwrap_or(0),
            track_id,
            paused: false,
            queue,
        };
        ("transfer", serde_json::to_value(transfer).ok()?)
    };
    Some(PendingCommand {
        id: -seq,
        kind: kind.to_owned(),
        args,
        handoff: Some(seq),
    })
}

/// A row stays until the handoff that takes its music, or waits for it, is over, because the start needs its queue. One that
/// played alone (`solo`) leaves its name in `member_away`: losing contact does not say that it is silent. It counts as alone
/// unless it says that it knows of another page (`$14`) and one is there. A player waits for a name for 24 h, so the names
/// stay an hour longer.
pub const UPSERT_SQL: &str = "WITH account AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), evicted AS (DELETE FROM public.member_devices WHERE user_id = (SELECT id FROM account) AND device_id <> $2 AND device_id NOT IN (SELECT device_id FROM public.member_devices WHERE user_id = $1 AND device_id <> $2 AND seen_at > now() - interval '45 seconds' ORDER BY seen_at DESC, device_id LIMIT 7) AND NOT EXISTS (SELECT 1 FROM public.member_handoffs h WHERE h.user_id = $1 AND NOT h.delivered AND h.created_at > now() - interval '30 seconds' AND (h.source = device_id OR device_id = ANY(h.waits) AND NOT (h.holds AND solo AND NOT paused))) RETURNING device_id, label, kind, visit, seen_at, account_session, solo AND NOT paused AS solo), parted AS (INSERT INTO public.member_away AS a (user_id, device_id, label, kind, visit, seen_at, account_session) SELECT $1, device_id, label, kind, visit, seen_at, account_session FROM evicted WHERE solo AND seen_at > now() - interval '25 hours' ON CONFLICT (user_id, device_id) DO UPDATE SET label = EXCLUDED.label, kind = EXCLUDED.kind, visit = EXCLUDED.visit, seen_at = EXCLUDED.seen_at, account_session = EXCLUDED.account_session), returned AS (DELETE FROM public.member_away WHERE user_id = $1 AND (device_id = $2 OR seen_at <= now() - interval '25 hours' OR device_id NOT IN (SELECT device_id FROM public.member_away WHERE user_id = $1 ORDER BY seen_at DESC, device_id LIMIT 7))), written AS (INSERT INTO public.member_devices AS d (user_id, device_id, label, kind, track_id, position_ms, paused, volume, state_at, seen_at, queue, queue_rev, visit, account_session, solo) SELECT id, $2, $3, $4, $6, $7, $8, $9, CASE WHEN $5 THEN now() END, now(), CASE WHEN $10 THEN $11::text[] END, $12, $13, $15, $5 AND NOT $8 AND ($14 OR NOT EXISTS (SELECT 1 FROM public.member_devices o WHERE o.user_id = $1 AND o.device_id <> $2 AND o.seen_at > now() - interval '40 seconds')) FROM account ON CONFLICT (user_id, device_id) DO UPDATE SET label = EXCLUDED.label, kind = EXCLUDED.kind, seen_at = EXCLUDED.seen_at, account_session = EXCLUDED.account_session, visit = GREATEST(d.visit, EXCLUDED.visit), solo = CASE WHEN $5 THEN EXCLUDED.solo ELSE d.solo END, queue = CASE WHEN $10 THEN EXCLUDED.queue ELSE d.queue END, queue_rev = CASE WHEN $10 THEN EXCLUDED.queue_rev ELSE d.queue_rev END, track_id = CASE WHEN $5 THEN EXCLUDED.track_id ELSE d.track_id END, position_ms = CASE WHEN $5 THEN EXCLUDED.position_ms ELSE d.position_ms END, paused = CASE WHEN $5 THEN EXCLUDED.paused ELSE d.paused END, volume = CASE WHEN $5 THEN EXCLUDED.volume ELSE d.volume END, state_at = CASE WHEN $5 THEN EXCLUDED.state_at ELSE d.state_at END WHERE d.seen_at <= now() - interval '250 milliseconds' RETURNING 1) SELECT (SELECT count(*) FROM account) AS accounts, (SELECT count(*) FROM written) AS written";

pub const LIST_SQL: &str = r#"
SELECT device_id, label, kind, track_id, position_ms, paused, volume::int4 AS volume, device_id = $2 AS is_self, queue_rev,
    CASE WHEN device_id = $3 THEN queue END AS queue,
    GREATEST(0, (EXTRACT(EPOCH FROM now() - seen_at) * 1000)::bigint) AS seen_ago_ms,
    CASE WHEN state_at IS NULL THEN NULL ELSE
    GREATEST(0, (EXTRACT(EPOCH FROM now() - state_at) * 1000)::bigint) END AS state_ago_ms
FROM public.member_devices WHERE user_id = $1
    AND COALESCE(substring(queue_rev FROM '^q[345]-'), '') =
    (SELECT COALESCE(substring(me.queue_rev FROM '^q[345]-'), '') FROM public.member_devices me WHERE me.user_id = $1 AND me.device_id = $2)
    AND seen_at > now() - interval '45 seconds' ORDER BY device_id
"#;

/// A `Beside` for one live device. An older page never hears of a handoff, so the API stops it, and refuses it a new start,
/// while a newer page has the music or a start for it is on its way. A start from any page while one for another device is on
/// its way would count as a play that nobody heard. A device that plays and is not `solo` stops by itself out of reach, so it
/// is told of a page that has signed off until its next sync marks it as alone.
pub const BESIDE_SQL: &str = r#"
WITH live AS (
    SELECT device_id, paused, solo, track_id, taken_seq, seen_at, COALESCE(substring(queue_rev FROM '^q[345]-'), '') AS version
    FROM public.member_devices WHERE user_id = $1 AND seen_at > now() - interval '45 seconds'
), starting AS (
    SELECT seq, destination FROM public.member_handoffs WHERE user_id = $1 AND (concerns IS NULL OR $2 = ANY(concerns))
      AND created_at > now() - interval '30 seconds' AND (NOT delivered OR destination = ANY(waits))
)
SELECT COALESCE(bool_or(o.device_id IS NOT NULL OR NOT me.paused AND NOT me.solo), FALSE) AS any,
    (EXTRACT(EPOCH FROM now() - max(o.seen_at) FILTER (WHERE me.version = 'q5-' AND NOT o.paused)) * 1000)::bigint AS older_ago_ms,
    COALESCE(bool_or(o.version = 'q5-' AND (EXISTS (SELECT 1 FROM starting s WHERE s.destination = o.device_id AND s.seq IS DISTINCT FROM o.taken_seq)
        OR NOT o.paused AND (o.track_id IS NOT NULL OR EXISTS (SELECT 1 FROM public.playback_leases l WHERE l.user_id = $1 AND l.session_id = o.device_id))
    )), FALSE) AS outdated,
    EXISTS (SELECT 1 FROM starting s JOIN live d ON d.device_id = s.destination
        WHERE s.destination <> $2 AND s.seq IS DISTINCT FROM d.taken_seq) AS yielding,
    (SELECT json_build_object('device_id', a.device_id, 'label', a.label, 'kind', a.kind,
        'seen_ago_ms', GREATEST(0, (EXTRACT(EPOCH FROM now() - a.seen_at) * 1000)::bigint),
        'lost', count(*) FILTER (WHERE a.seen_at <= now() - interval '17.5 seconds') OVER ())::text
     FROM (SELECT device_id, label, kind, seen_at FROM public.member_devices WHERE user_id = $1 AND solo AND NOT paused
         UNION ALL SELECT device_id, label, kind, seen_at FROM public.member_away WHERE user_id = $1) AS a
     WHERE a.device_id <> $2 ORDER BY a.seen_at > now() - interval '17.5 seconds', a.seen_at DESC LIMIT 1) AS solo
FROM live me LEFT JOIN live o ON o.version <> me.version WHERE me.device_id = $2
"#;

/// Every session that holds a live lease or may sound, first the one that stops first when the plan is full: a device already
/// asked to, then the reachable one whose song began first, one that will stop by itself, and at last a lost one that played
/// alone, the most recently heard first. A pause counts once it is newer than the lease, because a start is known here before
/// its device reports it.
pub const SOUNDING_SQL: &str = r#"
WITH lease AS (
    SELECT session_id, play_id, updated_at FROM public.playback_leases WHERE user_id = $1 AND expires_at > $2
      AND COALESCE(CASE WHEN continuation_epoch = epoch THEN continuation_deadline END, expires_at) > $2
    UNION ALL SELECT session_id, play_id, updated_at FROM public.playback_lease_slots
    WHERE user_id = $1 AND expires_at > $2 AND continuation_deadline > $2
), device AS (
    SELECT device_id, TRUE AS listed, paused, solo, seen_at, state_at, taken_seq FROM public.member_devices WHERE user_id = $1
    UNION ALL SELECT device_id, FALSE, FALSE, TRUE, seen_at, seen_at, NULL FROM public.member_away WHERE user_id = $1
), h AS (
    SELECT seq, destination, waits, delivered, max_streams FROM public.member_handoffs WHERE user_id = $1
      AND CASE WHEN delivered THEN destination = ANY(waits) ELSE created_at > now() - interval '30 seconds' END
), session AS (
    SELECT COALESCE(d.device_id, l.session_id) AS id, l.session_id IS NOT NULL AS leased, COALESCE(d.listed, FALSE) AS listed,
        COALESCE(d.solo AND d.seen_at <= now() - interval '17.5 seconds', FALSE) AS lost, h.delivered AS starting, h.max_streams,
        COALESCE(CASE WHEN d.device_id IS NULL THEN NOT starts_with(l.play_id, 'private_browser_') OR l.updated_at > $2 - 45
            WHEN NOT d.paused THEN d.solo OR d.seen_at > now() - interval '45 seconds'
            ELSE d.seen_at > now() - interval '45 seconds' AND (l.updated_at + 1 > COALESCE(EXTRACT(EPOCH FROM d.state_at), 0)
                OR EXISTS (SELECT 1 FROM public.device_commands c WHERE c.user_id = $1 AND c.target_device_id = d.device_id
                    AND c.kind IN ('play', 'transfer') AND c.created_at > now() - interval '30 seconds')) END, FALSE) AS plays,
        EXISTS (SELECT 1 FROM h WHERE NOT h.delivered AND d.device_id = ANY(h.waits)) AS asked,
        d.seen_at > now() - interval '17.5 seconds' AS near, d.seen_at, l.updated_at AS began
    FROM device d FULL JOIN lease l ON l.session_id = d.device_id
        LEFT JOIN h ON h.destination = d.device_id AND h.seq IS DISTINCT FROM d.taken_seq
)
SELECT id, plays, leased, listed, lost, starting, max_streams FROM session
ORDER BY CASE WHEN lost THEN 3 WHEN near AND asked THEN 0 WHEN near THEN 1 ELSE 2 END, CASE WHEN lost THEN seen_at END DESC, began NULLS FIRST, id
"#;

/// Return the newest handoff and its pause commands together. For the destination, taken_seq records an acknowledged start
/// only. After a lost reply, a later pause clears the wait without making the receiver's previous queue authoritative.
/// An earlier start may still be on its way to the destination, so `waits` can hold it. A device drops its own start for any
/// newer handoff that it sees, so one that leaves it alone (`concerns`) is not shown.
pub const STEP_SQL: &str = r#"
WITH h AS (SELECT seq, destination, source, waits, delivered, created_at FROM public.member_handoffs
    WHERE user_id = $1 AND (concerns IS NULL OR $2 = ANY(concerns))),
taken AS (
    UPDATE public.member_devices d
    SET taken_seq = CASE WHEN h.destination <> $2 OR (h.delivered AND $3 = h.seq) THEN h.seq END,
        taken_at = CASE WHEN h.destination <> $2 AND $4 >= h.seq THEN h.created_at ELSE now() END
    FROM h WHERE d.user_id = $1 AND d.device_id = $2 AND d.taken_seq IS DISTINCT FROM h.seq
      AND CASE WHEN h.destination <> $2 THEN $4::int8 IS NULL OR $4 >= h.seq
        ELSE d.taken_at IS NULL OR d.taken_at < h.created_at OR (h.delivered AND $3 = h.seq) END
),
answered AS (
    UPDATE public.member_handoffs m
    SET waits = CASE WHEN d.paused THEN array_remove(m.waits, $2) ELSE ARRAY[$2::text] END
    FROM public.member_devices d
    WHERE m.user_id = $1 AND d.user_id = $1 AND d.device_id = $2
      AND CASE WHEN d.paused AND $4 IS NOT NULL THEN $4 >= m.seq
        ELSE d.state_at > d.taken_at AND d.taken_at >= m.created_at AND (m.destination = $2 OR d.taken_seq = m.seq) END
      AND ((m.delivered AND m.destination = $2 AND d.paused = ($2 = ANY(m.waits)))
        OR (NOT m.delivered AND m.destination <> $2 AND d.paused AND $2 = ANY(m.waits)))
),
delivered AS (
    UPDATE public.member_handoffs m SET delivered = TRUE, waits = ARRAY[m.destination]
    WHERE m.user_id = $1 AND m.destination = $2 AND NOT m.delivered
    AND EXISTS (SELECT 1 FROM public.member_devices src WHERE src.user_id = $1 AND src.device_id = m.source AND src.track_id IS NOT NULL)
    AND m.created_at > now() - interval '30 seconds'
    AND NOT EXISTS (SELECT 1 FROM unnest(m.waits) AS w (device_id)
    LEFT JOIN public.member_devices d ON d.user_id = $1 AND d.device_id = w.device_id
    WHERE w.device_id <> $2 AND ((d.seen_at > now() - interval '45 seconds') IS NOT FALSE OR (m.holds AND d.solo AND NOT d.paused)) AND (d.taken_seq IS NULL OR d.taken_seq < m.seq OR d.state_at IS NULL OR d.state_at <= d.taken_at OR NOT d.paused))
    RETURNING m.seq, m.source),
popped AS (
    DELETE FROM public.device_commands WHERE user_id = $1 AND (target_device_id = $2 OR created_at <= now() - interval '30 seconds') RETURNING id, target_device_id, kind, args, created_at)
SELECT h.seq, h.destination, delivered.seq AS delivered_seq, delivered.source = $2 AS resume, s.track_id, s.position_ms, s.queue,
    h.delivered AND EXISTS (SELECT 1 FROM public.member_devices d
        WHERE d.user_id = $1 AND d.device_id = h.destination AND d.taken_seq = h.seq) AS accepted,
    delivered.source = $2 AND EXISTS (
        SELECT 1 FROM (SELECT user_id, session_id FROM public.playback_leases UNION ALL SELECT user_id, session_id FROM public.playback_lease_slots
            WHERE expires_at > EXTRACT(EPOCH FROM now())) l JOIN public.member_devices peer
            ON peer.user_id = l.user_id AND peer.device_id = l.session_id
        WHERE l.user_id = $1 AND l.session_id <> $2 AND peer.paused AND peer.taken_seq = delivered.seq
            AND peer.state_at > peer.taken_at AND peer.seen_at > now() - interval '45 seconds'
            AND peer.queue_rev LIKE 'q5-%' AND peer.track_id IS NOT NULL) AS displaced,
    COALESCE((SELECT json_agg(json_build_object('id', id, 'kind', kind, 'args', args) ORDER BY id)
    FROM popped WHERE target_device_id = $2 AND created_at > now() - interval '30 seconds'), '[]')::text AS commands,
    h.source, CASE WHEN h.delivered THEN h.destination = ANY(h.waits)
        ELSE h.created_at > now() - interval '30 seconds' END AS pending,
    CASE WHEN h.destination <> $2 OR h.delivered OR delivered.seq IS NOT NULL THEN h.seq ELSE h.seq - 1 END AS heard
FROM (SELECT 1) AS one LEFT JOIN h ON TRUE LEFT JOIN delivered ON TRUE
    LEFT JOIN public.member_devices s ON s.user_id = $1 AND s.device_id = delivered.source
"#;

/// A remote picker can lag a move, and a cached pause can predate the pick, so wait for the source to report again. A
/// delivered destination may sound even once its row is gone. One that left its name is waited for with `$8`, any other
/// without a row only by the player that sent it the music (`$7`). With room for more than one device, `$9` names those that
/// stop beside the source that the player names, see `Sounding::yielding`. It is null when all of them do.
pub const HANDOFF_SQL: &str = r#"
WITH account AS MATERIALIZED (
    SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE
), held AS MATERIALIZED (
    SELECT user_id, session_id FROM public.playback_leases WHERE user_id = $1
    UNION ALL SELECT user_id, session_id FROM public.playback_lease_slots WHERE user_id = $1 AND $9::text[] IS NOT NULL
), named AS MATERIALIZED (
    SELECT d.user_id FROM public.member_devices d JOIN account ON account.id = d.user_id
    WHERE d.device_id IN ($2, $3) AND d.queue_rev LIKE 'q5-%'
      AND (d.seen_at > now() - interval '45 seconds' OR ($4::int8 IS NOT NULL AND d.device_id = $3 AND d.solo AND NOT d.paused))
      AND (NOT $6 OR ($2 = $3 AND EXISTS (
          SELECT 1 FROM held l JOIN public.member_devices peer
            ON peer.user_id = l.user_id AND peer.device_id = l.session_id
          WHERE l.user_id = $1 AND l.session_id <> $2 AND peer.track_id IS NOT NULL
            AND (peer.seen_at > now() - interval '45 seconds' OR peer.solo AND NOT peer.paused) AND peer.queue_rev LIKE 'q5-%'
          UNION ALL SELECT 1 FROM held l JOIN public.member_away a ON a.user_id = l.user_id AND a.device_id = l.session_id
          WHERE l.user_id = $1 AND l.session_id <> $2)))
    GROUP BY d.user_id HAVING bool_or(d.device_id = $2) AND bool_or(d.device_id = $3 AND d.track_id IS NOT NULL)
), sounding AS MATERIALIZED (
    SELECT d.device_id FROM public.member_devices d WHERE d.user_id = $1 AND d.device_id <> $2 AND $9 IS NULL
      AND (NOT d.paused OR ($2 = $3 AND $4::int8 IS NULL AND d.seen_at > now() - interval '45 seconds'
          AND d.device_id IN (SELECT session_id FROM public.playback_leases WHERE user_id = $1)) OR d.device_id IN (
          SELECT c.target_device_id FROM public.device_commands c
          WHERE c.user_id = $1 AND c.kind IN ('play', 'transfer') AND c.created_at > now() - interval '30 seconds'))
    UNION SELECT device_id FROM public.member_away WHERE user_id = $1 AND device_id <> $2 AND $8 AND $9 IS NULL
    UNION SELECT unnest($9)
), made AS (
    INSERT INTO public.member_handoffs AS m (user_id, seq, destination, source, waits, delivered, created_at, holds)
    SELECT user_id, 1, $2, $3, ARRAY(SELECT device_id FROM sounding UNION SELECT $3 WHERE $3 <> $2 ORDER BY 1), FALSE, now(), $8
    FROM named WHERE $4::int8 IS NULL OR EXISTS (SELECT 1 FROM public.member_handoffs WHERE user_id = $1)
    ON CONFLICT (user_id) DO UPDATE SET seq = m.seq + 1, destination = EXCLUDED.destination,
        (source, waits) = (
            SELECT origin.id, ARRAY(
                SELECT device_id FROM sounding
                UNION SELECT origin.id WHERE origin.id <> $2
                UNION SELECT w.device_id FROM unnest(m.waits) AS w(device_id)
                    LEFT JOIN public.member_devices d ON d.user_id = m.user_id AND d.device_id = w.device_id
                    WHERE $9 IS NULL AND CASE WHEN m.delivered THEN w.device_id = m.destination
                            AND ($8 OR NOT EXISTS (SELECT 1 FROM public.member_away a WHERE a.user_id = m.user_id AND a.device_id = w.device_id))
                        WHEN d.device_id IS NULL THEN w.device_id = $7
                        ELSE (d.taken_seq >= m.seq AND d.paused AND d.state_at > d.taken_at) IS NOT TRUE END
                ORDER BY 1
            ) FROM (SELECT CASE
                WHEN $9 IS NULL AND NOT $5 AND NOT $6 AND m.delivered AND (m.source = $3 OR m.destination = $7) AND m.destination <> $2
                    AND EXISTS (SELECT 1 FROM public.member_devices s WHERE s.user_id = m.user_id AND s.device_id = $3 AND s.paused)
                    AND (EXISTS (SELECT 1 FROM public.member_devices p WHERE p.user_id = m.user_id AND p.device_id = m.destination AND p.taken_seq = m.seq AND p.track_id IS NOT NULL)
                        OR (m.destination = $7 AND m.destination = ANY(m.waits) AND (m.source = m.destination OR NOT EXISTS (
                            SELECT 1 FROM public.member_devices p WHERE p.user_id = m.user_id AND p.device_id = m.destination))))
                    THEN m.destination
                WHEN NOT m.delivered AND $4 IS NULL AND $2 = $3 AND m.destination = $2 AND m.source = ANY(m.waits)
                    AND (m.source = $7 OR EXISTS (SELECT 1 FROM public.member_devices p WHERE p.user_id = m.user_id AND p.device_id = m.source))
                    THEN m.source
                ELSE $3 END AS id) origin
        ), delivered = FALSE, created_at = now(), holds = EXCLUDED.holds, concerns = NULL, max_streams = NULL
    WHERE $4::int8 IS NULL OR (m.seq = $4 AND NOT m.delivered)
    RETURNING m.seq, m.waits
), purged AS (
    DELETE FROM public.device_commands WHERE user_id = $1 AND created_at <= now() - interval '30 seconds'
), paused AS (
    INSERT INTO public.device_commands (user_id, target_device_id, kind, args, created_at)
    SELECT $1, w, 'pause', '{}'::jsonb, now() FROM made, unnest(made.waits) AS w WHERE w <> $2
)
SELECT (SELECT count(*) FROM named) AS named, (SELECT seq FROM made) AS seq
"#;

/// Shows the handoff `$2` only to its own devices, and to the one whose start it replaced (`$3`). It made room for one more
/// under the limit `$4`.
pub const CONCERNS_SQL: &str = "UPDATE public.member_handoffs SET concerns = waits || ARRAY[destination, source] || $3::text[], max_streams = $4 WHERE user_id = $1 AND seq = $2";

/// The member no longer wants a start that is still waiting: whoever comes back plays on.
pub const CANCEL_SQL: &str = r#"
WITH ended AS (
    UPDATE public.member_handoffs SET created_at = now() - interval '30 seconds'
    WHERE user_id = $1 AND destination = $2 AND seq = $3 AND NOT delivered RETURNING seq, waits
), unsent AS (
    DELETE FROM public.device_commands WHERE user_id = $1 AND kind = 'pause' AND target_device_id IN (SELECT unnest(waits) FROM ended)
)
SELECT seq FROM ended
"#;

pub const COMMAND_SQL: &str = r#"
WITH account AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE),
purged AS (DELETE FROM public.device_commands WHERE user_id = $1 AND created_at <= now() - interval '30 seconds')
INSERT INTO public.device_commands (user_id, target_device_id, kind, args, created_at)
SELECT d.user_id, d.device_id, $3, $4::jsonb, now() FROM public.member_devices d JOIN account ON account.id = d.user_id
WHERE d.device_id = $2
    AND ($3 <> 'transfer' OR (d.queue_rev ~ '^q[345]-') IS NOT TRUE)
    AND d.seen_at > now() - interval '45 seconds' RETURNING id
"#;

/// For a device whose syncs get no answer: whether another one still plays or is about to, after asking each of those to
/// pause. It is no handoff, because this device could not report its start, and the paused one would then go on. A pause that
/// waits for this device is older than the press that brought it here. `$4` names those that have to stop, null for all.
pub const STOP_OTHERS_SQL: &str = r#"
WITH back AS (
    UPDATE public.member_devices SET visit = GREATEST(visit, $3) WHERE user_id = $1 AND device_id = $2
), overruled AS (
    DELETE FROM public.device_commands WHERE user_id = $1 AND target_device_id = $2 AND kind = 'pause'
), playing AS MATERIALIZED (
    SELECT d.device_id FROM public.member_devices d JOIN public.users u ON u.id = d.user_id AND u.deleting_at IS NULL
    WHERE d.user_id = $1 AND d.device_id <> $2 AND d.seen_at > now() - interval '45 seconds' AND ($4::text[] IS NULL OR d.device_id = ANY($4))
      AND ($4 IS NOT NULL OR NOT d.paused OR EXISTS (SELECT 1 FROM public.member_handoffs h WHERE h.user_id = $1 AND h.destination = d.device_id
          AND h.created_at > now() - interval '30 seconds' AND (NOT h.delivered OR h.destination = ANY(h.waits))))
), told AS (
    INSERT INTO public.device_commands (user_id, target_device_id, kind, args, created_at)
    SELECT $1, device_id, 'pause', '{}'::jsonb, now() FROM playing WHERE NOT EXISTS (
        SELECT 1 FROM public.device_commands c WHERE c.user_id = $1 AND c.target_device_id = playing.device_id
          AND c.kind = 'pause' AND c.created_at > now() - interval '30 seconds')
)
SELECT EXISTS (SELECT 1 FROM playing) AS playing,
    (SELECT json_build_object('device_id', a.device_id, 'label', a.label, 'kind', a.kind,
        'seen_ago_ms', GREATEST(0, (EXTRACT(EPOCH FROM now() - a.seen_at) * 1000)::bigint),
        'lost', count(*) FILTER (WHERE a.seen_at <= now() - interval '17.5 seconds') OVER ())::text
     FROM (SELECT device_id, label, kind, seen_at FROM public.member_devices WHERE user_id = $1 AND solo AND NOT paused
         UNION ALL SELECT device_id, label, kind, seen_at FROM public.member_away WHERE user_id = $1) AS a
     WHERE a.device_id <> $2 ORDER BY a.seen_at > now() - interval '17.5 seconds', a.seen_at DESC LIMIT 1) AS solo
"#;

/// A device whose syncs fail still counts as one that plays, so a start elsewhere waits for it. It cannot hear of a handoff.
/// The pause that came with one is its answer here, and once it says it is paused that handoff goes on without it, except
/// for a start that went out to this very device. A report that is not stored has no answer, because nothing waits for it.
pub const UNSYNCED_SQL: &str = r#"
WITH account AS MATERIALIZED (
    SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE
), written AS (
    INSERT INTO public.member_devices AS d (user_id, device_id, label, kind, track_id, position_ms, paused, volume, state_at, seen_at, queue_rev, visit, account_session, solo)
    SELECT id, $2, $3, $4, $5, $6, $7, $8, now(), now(), 'q5-pending', $9, $11, NOT $7 AND $10 FROM account
    WHERE (SELECT count(*) FROM public.member_devices WHERE user_id = $1 AND device_id <> $2) < 8
    ON CONFLICT (user_id, device_id) DO UPDATE SET track_id = EXCLUDED.track_id, position_ms = EXCLUDED.position_ms,
        paused = EXCLUDED.paused, volume = EXCLUDED.volume, state_at = EXCLUDED.state_at, seen_at = EXCLUDED.seen_at,
        account_session = EXCLUDED.account_session, visit = GREATEST(d.visit, EXCLUDED.visit), solo = EXCLUDED.solo
    RETURNING 1
), returned AS (
    DELETE FROM public.member_away WHERE user_id = $1 AND device_id = $2
), released AS (
    UPDATE public.member_handoffs SET waits = array_remove(waits, $2)
    WHERE user_id = $1 AND $7 AND $2 = ANY(waits) AND NOT (delivered AND destination = $2)
), answered AS (
    DELETE FROM public.device_commands WHERE user_id = $1 AND target_device_id = $2 AND kind = 'pause' AND $7
)
SELECT NOT $7 AND EXISTS (SELECT 1 FROM public.device_commands WHERE user_id = $1 AND target_device_id = $2 AND kind = 'pause'
    AND created_at > now() - interval '30 seconds') AS stop FROM written
"#;

/// A device that says it is leaving is silent: no handoff waits on it any longer, and its lease takes no place, as if the
/// 45 seconds in `SOUNDING_SQL` were over. Its play stays valid, because the browser can bring the page back. That can even
/// be before this arrives, so it removes only what the page said up to its visit `$3`. An older page names none.
pub const REMOVE_SQL: &str = r#"
WITH gone AS (
    DELETE FROM public.member_devices WHERE user_id = $1 AND device_id = $2 AND ($3::int8 IS NULL OR visit <= $3)
    RETURNING device_id
), forgotten AS (
    DELETE FROM public.member_away WHERE user_id = $1 AND device_id = $2 AND ($3::int8 IS NULL OR visit <= $3)
), unsent AS (
    DELETE FROM public.device_commands WHERE user_id = $1 AND kind = 'pause' AND EXISTS (SELECT 1 FROM gone) AND target_device_id IN (
        SELECT unnest(waits) FROM public.member_handoffs WHERE user_id = $1 AND holds AND destination = $2 AND NOT delivered)
), silent AS (
    SELECT 1 WHERE EXISTS (SELECT 1 FROM gone)
        OR NOT EXISTS (SELECT 1 FROM public.member_devices WHERE user_id = $1 AND device_id = $2)
            AND NOT EXISTS (SELECT 1 FROM public.member_away WHERE user_id = $1 AND device_id = $2 AND visit > $3)
), zero AS (
    UPDATE public.playback_leases SET updated_at = updated_at - 45 WHERE user_id = $1 AND session_id = $2 AND EXISTS (SELECT 1 FROM silent)
), extra AS (
    UPDATE public.playback_lease_slots SET updated_at = updated_at - 45 WHERE user_id = $1 AND session_id = $2 AND EXISTS (SELECT 1 FROM silent)
)
UPDATE public.member_handoffs SET waits = array_remove(waits, $2),
    created_at = CASE WHEN holds AND destination = $2 AND NOT delivered THEN now() - interval '30 seconds' ELSE created_at END
WHERE user_id = $1 AND ($2 = ANY(waits) OR holds AND destination = $2 AND NOT delivered) AND (EXISTS (SELECT 1 FROM gone)
    OR NOT EXISTS (SELECT 1 FROM public.member_devices WHERE user_id = $1 AND device_id = $2)
        AND NOT (holds AND EXISTS (SELECT 1 FROM public.member_away WHERE user_id = $1 AND device_id = $2 AND visit > $3)))
"#;

/// Signing out revokes the browser's auth session before its page can call `DELETE /v1/me/devices/:id`. Clear every
/// browser device and lease tied to `$2` (or every browser session of `$1` when `$2` is null, for revoke-all), leaving
/// other browsers' auth sessions and service-account streams untouched.
pub const REMOVE_SESSION_SQL: &str = r#"
WITH receipts AS MATERIALIZED (
    SELECT session_id AS device_id FROM public.playback_leases
    WHERE user_id = $1 AND starts_with(play_id, 'private_browser_')
      AND browser_receipt->>'service_credential' IS NULL
      AND ($2::text IS NULL OR browser_receipt->>'account_session' = $2)
    UNION
    SELECT session_id AS device_id FROM public.playback_lease_slots
    WHERE user_id = $1 AND starts_with(play_id, 'private_browser_')
      AND browser_receipt->>'service_credential' IS NULL
      AND ($2::text IS NULL OR browser_receipt->>'account_session' = $2)
), owned AS MATERIALIZED (
    SELECT device_id, account_session FROM public.member_devices WHERE user_id = $1
    UNION ALL
    SELECT device_id, account_session FROM public.member_away WHERE user_id = $1
), ids AS MATERIALIZED (
    SELECT device_id FROM owned WHERE $2::text IS NULL OR account_session = $2
    UNION
    SELECT device_id FROM receipts r WHERE NOT EXISTS (
        SELECT 1 FROM owned d WHERE d.device_id = r.device_id AND d.account_session <> $2)
), gone AS (
    DELETE FROM public.member_devices WHERE user_id = $1 AND device_id IN (SELECT device_id FROM ids)
    RETURNING device_id
), forgotten AS (
    DELETE FROM public.member_away WHERE user_id = $1 AND device_id IN (SELECT device_id FROM ids)
), unsent AS (
    DELETE FROM public.device_commands WHERE user_id = $1 AND kind = 'pause' AND target_device_id IN (
        SELECT unnest(waits) FROM public.member_handoffs
        WHERE user_id = $1 AND holds AND NOT delivered AND destination IN (SELECT device_id FROM gone))
), zero AS (
    UPDATE public.playback_leases SET updated_at = GREATEST(0, updated_at - 45)
    WHERE user_id = $1 AND starts_with(play_id, 'private_browser_')
      AND browser_receipt->>'service_credential' IS NULL
      AND ($2::text IS NULL OR browser_receipt->>'account_session' = $2)
), extra AS (
    UPDATE public.playback_lease_slots SET updated_at = GREATEST(0, updated_at - 45)
    WHERE user_id = $1 AND starts_with(play_id, 'private_browser_')
      AND browser_receipt->>'service_credential' IS NULL
      AND ($2::text IS NULL OR browser_receipt->>'account_session' = $2)
)
UPDATE public.member_handoffs
SET waits = ARRAY(SELECT w FROM unnest(waits) AS w WHERE NOT EXISTS (SELECT 1 FROM ids WHERE ids.device_id = w)),
    created_at = CASE WHEN holds AND NOT delivered AND EXISTS (SELECT 1 FROM ids WHERE ids.device_id = destination)
        THEN now() - interval '30 seconds' ELSE created_at END
WHERE user_id = $1 AND (EXISTS (SELECT 1 FROM ids WHERE ids.device_id = ANY(waits))
    OR holds AND NOT delivered AND EXISTS (SELECT 1 FROM ids WHERE ids.device_id = destination))
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sync_body(overrides: Value) -> Vec<u8> {
        let mut body = json!({"device_id": "tab-1", "label": "Chrome on Mac", "kind": "desktop"});
        for (key, value) in overrides.as_object().unwrap() {
            body[key] = value.clone();
        }
        body.to_string().into_bytes()
    }

    #[test]
    fn sync_accepts_a_device_with_or_without_state() {
        let bare = Sync::parse(&sync_body(json!({"label": "  Pixel 9 "}))).unwrap();
        assert_eq!(
            (bare.label.as_str(), bare.kind),
            ("Pixel 9", DeviceKind::Desktop)
        );
        assert_eq!(bare.state, None);

        let playing =
            json!({"track_id": "abc-1", "position_ms": 5, "paused": false, "volume": 100});
        let state = Sync::parse(&sync_body(json!({"state": playing})))
            .unwrap()
            .state
            .unwrap();
        assert_eq!(
            (state.track_id.as_deref(), state.position_ms),
            (Some("abc-1"), Some(5))
        );

        let idle = json!({"track_id": null, "position_ms": 9, "paused": true, "volume": 0});
        let state = Sync::parse(&sync_body(json!({"state": idle})))
            .unwrap()
            .state
            .unwrap();
        assert_eq!((state.track_id, state.position_ms), (None, None));
    }

    #[test]
    fn sync_rejects_every_field_out_of_bounds() {
        let state = |patch: Value| {
            let mut state =
                json!({"track_id": "t", "position_ms": 1, "paused": true, "volume": 50});
            for (key, value) in patch.as_object().unwrap() {
                state[key] = value.clone();
            }
            json!({"state": state})
        };
        let long_label = "x".repeat(41);
        let long_id = "d".repeat(129);
        let long_track = "t".repeat(513);
        for bad in [
            json!({"device_id": ""}),
            json!({"device_id": long_id}),
            json!({"device_id": "a/b"}),
            json!({"device_id": "a?b"}),
            json!({"label": " "}),
            json!({"label": long_label}),
            json!({"label": "bad\nlabel"}),
            json!({"kind": "watch"}),
            json!({"extra": 1}),
            state(json!({"position_ms": -1})),
            state(json!({"volume": 101})),
            state(json!({"volume": -1})),
            state(json!({"track_id": "a:b"})),
            state(json!({"track_id": long_track})),
            state(json!({"extra": 1})),
        ] {
            assert_eq!(Sync::parse(&sync_body(bad.clone())), None, "{bad}");
        }
        for malformed in ["[]", "null", "{", "", r#"["d","l","desktop",null]"#] {
            assert_eq!(Sync::parse(malformed.as_bytes()), None, "{malformed}");
        }
        let forty = "x".repeat(40);
        assert!(Sync::parse(&sync_body(json!({"label": forty}))).is_some());
    }

    #[test]
    fn sync_carries_a_bounded_queue_and_names_one_device_to_read() {
        let full: Vec<String> = (0..MAX_QUEUE).map(|n| format!("t{}", n % 7)).collect();
        let sync = Sync::parse(&sync_body(
            json!({"queue": {"rev": "2000-abc", "ids": full}, "queue_of": "tab-2"}),
        ))
        .unwrap();
        assert_eq!(sync.queue.map(|queue| queue.ids.len()), Some(MAX_QUEUE));
        assert_eq!(sync.queue_of.as_deref(), Some("tab-2"));

        let over: Vec<String> = (0..=MAX_QUEUE).map(|n| format!("t{n}")).collect();
        let long_rev = "r".repeat(65);
        for bad in [
            json!({"queue": {"rev": "1", "ids": over}}),
            json!({"queue": {"rev": "", "ids": []}}),
            json!({"queue": {"rev": "q3-a", "ids": []}}),
            json!({"queue": {"rev": "q4-a", "ids": []}}),
            json!({"queue": {"rev": "q5-a", "ids": []}}),
            json!({"coordinated": true, "queue_version": 5}),
            json!({"coordinated": true, "accepted": 1, "queue_version": 6}),
            json!({"coordinated": true, "accepted": 1, "queue_version": 5, "heard": -1}),
            json!({"coordinated": true, "accepted": 1, "heard": 1}),
            json!({"coordinated": true, "accepted": 1, "queue_version": 5, "queue": {"rev": "q4-a", "ids": []}}),
            json!({"coordinated": true, "accepted": 1, "queue": {"rev": "q5-a", "ids": []}}),
            json!({"coordinated": true, "accepted": -1}),
            json!({"accepted": 1}),
            json!({"coordinated": true, "accepted": 1, "queue": {"rev": "q3-a", "ids": []}}),
            json!({"coordinated": true, "queue": {"rev": "q4-a", "ids": []}}),
            json!({"coordinated": true, "queue": {"rev": "q2-a", "ids": []}}),
            json!({"queue": {"rev": long_rev, "ids": []}}),
            json!({"queue": {"rev": "1", "ids": ["a b"]}}),
            json!({"queue": {"rev": "1", "ids": [], "at": 0}}),
            json!({"queue": {"ids": []}}),
            json!({"queue": ["t1"]}),
            json!({"queue_of": "a/b"}),
            json!({"queue_of": ""}),
        ] {
            assert_eq!(Sync::parse(&sync_body(bad.clone())), None, "{bad}");
        }
    }

    #[test]
    fn commands_take_exactly_their_own_args() {
        let parse = |body: Value| Command::parse(body.to_string().as_bytes());
        assert_eq!(parse(json!({"kind": "pause"})), Some(Command::Pause));
        assert_eq!(
            parse(json!({"kind": "next", "args": {}})),
            Some(Command::Next)
        );
        assert_eq!(
            parse(json!({"kind": "volume", "args": {"level": 100}})),
            Some(Command::Volume { level: 100 })
        );
        let transfer =
            json!({"track_id": "t1", "position_ms": 12, "paused": false, "queue": ["t2", "t3"]});
        let Some(Command::Transfer(parsed)) = parse(json!({"kind": "transfer", "args": transfer}))
        else {
            panic!("transfer");
        };
        assert_eq!((parsed.track_id.as_str(), parsed.queue.len()), ("t1", 2));

        let queue = |ids: Vec<String>| json!({"kind": "transfer", "args": {"track_id": "t", "position_ms": 0, "paused": true, "queue": ids}});
        let full: Vec<String> = (0..MAX_QUEUE).map(|n| format!("t{n}")).collect();
        let over: Vec<String> = (0..=MAX_QUEUE).map(|n| format!("t{n}")).collect();
        assert!(parse(queue(full)).is_some());
        for bad in [
            json!({"kind": "stop"}),
            json!({"kind": "pause", "args": {"level": 1}}),
            json!({"kind": "play", "args": []}),
            json!({"kind": "volume"}),
            json!({"kind": "volume", "args": {"level": 101}}),
            json!({"kind": "volume", "args": {"level": -1}}),
            json!({"kind": "volume", "args": {"level": 5, "x": 1}}),
            json!({"kind": "transfer", "args": {"track_id": "t", "position_ms": -1, "paused": true, "queue": []}}),
            json!({"kind": "transfer", "args": {"track_id": "t", "position_ms": 0, "paused": true}}),
            json!({"kind": "transfer", "args": {"track_id": "t", "position_ms": 0, "paused": true, "queue": [], "grant": "x"}}),
            json!({"kind": "transfer", "args": {"track_id": "https://x/y", "position_ms": 0, "paused": true, "queue": []}}),
            json!({"kind": "transfer", "args": {"track_id": "t", "position_ms": 0, "paused": true, "queue": ["a b"]}}),
            queue(over),
            json!({"kind": "play", "target": "x"}),
        ] {
            assert_eq!(parse(bad.clone()), None, "{bad}");
        }
    }

    #[test]
    fn stored_args_are_the_validated_form() {
        let command = Command::parse(br#"{"kind":"volume","args":{"level":30}}"#).unwrap();
        assert_eq!(
            (command.kind(), command.args_json()),
            ("volume", r#"{"level":30}"#.to_owned())
        );
        assert_eq!(Command::Play.args_json(), "{}");
        let transfer = Command::parse(
            br#"{"kind":"transfer","args":{"track_id":"t","position_ms":3,"paused":true,"queue":["u"]}}"#,
        )
        .unwrap();
        let stored: Value = serde_json::from_str(&transfer.args_json()).unwrap();
        assert_eq!(
            stored,
            json!({"track_id": "t", "position_ms": 3, "paused": true, "queue": ["u"]})
        );
    }

    #[test]
    fn a_handoff_names_a_device_and_at_most_the_handoff_it_replaces() {
        let parse = |body: Value| Handoff::parse(body.to_string().as_bytes());
        assert_eq!(
            parse(json!({"from": "tab-2", "local": false})),
            Some(Handoff {
                from: "tab-2".into(),
                after: None,
                local: false,
                displaced: false,
                follow: None,
                solo: None
            })
        );
        assert_eq!(
            parse(json!({"from": "tab-2", "local": false, "after": 7})).and_then(|h| h.after),
            Some(7)
        );
        for bad in [
            json!({}),
            json!({"from": "tab-2"}),
            json!({"from": "", "local": false}),
            json!({"from": "a/b", "local":false}),
            json!({"from": "tab-2", "local":false, "follow":"a/b"}),
            json!({"from": "tab-2", "local": false, "after": 0}),
            json!({"from": "tab-2", "local": false, "after": -1}),
            json!({"from": "tab-2", "local": false, "after": "7"}),
            json!({"from": "tab-2", "to": "tab-3"}),
            json!(["tab-2"]),
        ] {
            assert_eq!(parse(bad.clone()), None, "{bad}");
        }
    }

    #[test]
    fn a_delivered_handoff_is_a_transfer_older_clients_already_run() {
        let transfer = delivered_command(
            4,
            false,
            false,
            Some("t2".into()),
            Some(7_000),
            Some(vec!["t2".into(), "t3".into()]),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&transfer).unwrap(),
            json!({"id": -4, "kind": "transfer", "handoff": 4,
                "args": {"track_id": "t2", "position_ms": 7_000, "paused": false, "queue": ["t2", "t3"]}})
        );
        let bare = delivered_command(5, false, false, Some("t2".into()), Some(0), None).unwrap();
        assert_eq!(bare.args["queue"], json!([]));
        let resume = delivered_command(6, true, false, None, None, None).unwrap();
        assert_eq!((resume.kind.as_str(), &resume.args), ("play", &json!({})));
        assert_eq!(delivered_command(7, false, false, None, None, None), None);
        let popped: Vec<PendingCommand> =
            serde_json::from_str(r#"[{"id":3,"kind":"pause","args":{}}]"#).unwrap();
        assert_eq!(
            serde_json::to_value(&popped[0]).unwrap(),
            json!({"id": 3, "kind": "pause", "args": {}})
        );
    }

    #[test]
    fn poll_hint_is_fast_only_beside_another_device() {
        let device = |is_self| DeviceView {
            device_id: "d".into(),
            label: "l".into(),
            kind: DeviceKind::Phone,
            is_self,
            state: None,
            seen_ago_ms: 0,
            queue_rev: None,
            queue: None,
        };
        let reply = |devices| SyncReply {
            devices,
            commands: Vec::new(),
            handoff: None,
            beside: Beside::default(),
            max_streams: 1,
        };
        assert_eq!(reply(vec![]).poll_hint_ms(), IDLE_POLL_MS);
        assert_eq!(reply(vec![device(true)]).poll_hint_ms(), IDLE_POLL_MS);
        assert_eq!(
            reply(vec![device(true), device(false)]).poll_hint_ms(),
            BUSY_POLL_MS
        );
    }
}
