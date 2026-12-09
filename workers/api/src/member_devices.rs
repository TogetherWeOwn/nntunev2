//! Connected devices: a member's live player sessions and the remote-control
//! commands between them. Pure model, request parsing and SQL for migration
//! 0093; `handlers/member_devices_http.rs` routes, `worker_entry` runs the SQL.
//!
//! A device is a client playback session id (the `session_id` it sends to
//! `POST /v1/plays`). It is live while it synced under 45 s ago (the playback
//! lease TTL), and a member keeps at most 8 live. A command is a 30 s mailbox
//! row for one target; the target's sync deletes it, so each command is
//! delivered at most once. A command carries track ids only. Never a grant, a
//! stream URL or a receipt: the target mints its own grant through
//! `POST /v1/plays`, so every playback gate applies to it unchanged.
//!
//! The SQL below spells those limits, and the 250 ms floor between one device's
//! syncs, as literals.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ledger::{is_valid_key_field, MAX_TRACK_ID_LEN};

pub const MAX_DEVICE_ID_LEN: usize = 128;
const MAX_LABEL_CHARS: usize = 40;
const MAX_QUEUE: usize = 100;
/// Client poll cadence hints: fast while another device is live to command.
pub const BUSY_POLL_MS: u64 = 2_000;
pub const IDLE_POLL_MS: u64 = 15_000;

/// Serde also reads positional arrays into a struct; a body must be an object.
fn is_object(body: &[u8]) -> bool {
    body.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{')
}

/// URL-safe, so a device id can sit in a path segment unescaped.
pub fn valid_device_id(id: &str) -> bool {
    is_valid_key_field(id, MAX_DEVICE_ID_LEN)
}

fn valid_track_id(id: &str) -> bool {
    is_valid_key_field(id, MAX_TRACK_ID_LEN)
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

/// What a device last reported about its own player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceState {
    pub track_id: Option<String>,
    /// `None` exactly when there is no track.
    pub position_ms: Option<i32>,
    pub paused: bool,
    pub volume: u8,
}

/// A validated sync request. Build it only through [`Sync::parse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sync {
    pub device_id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub state: Option<DeviceState>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncBody {
    device_id: String,
    label: String,
    kind: DeviceKind,
    state: Option<StateBody>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StateBody {
    track_id: Option<String>,
    position_ms: i32,
    paused: bool,
    volume: u8,
}

impl Sync {
    /// `body` is the raw request body. Anything out of bounds is `None`.
    pub fn parse(body: &[u8]) -> Option<Self> {
        if !is_object(body) {
            return None;
        }
        let body: SyncBody = serde_json::from_slice(body).ok()?;
        if !valid_device_id(&body.device_id) {
            return None;
        }
        let label = body.label.trim();
        if label.is_empty()
            || label.chars().count() > MAX_LABEL_CHARS
            || label.chars().any(char::is_control)
        {
            return None;
        }
        let state = match body.state {
            None => None,
            Some(state) => {
                if state.position_ms < 0
                    || state.volume > 100
                    || state
                        .track_id
                        .as_deref()
                        .is_some_and(|id| !valid_track_id(id))
                {
                    return None;
                }
                Some(DeviceState {
                    position_ms: state.track_id.as_ref().map(|_| state.position_ms),
                    track_id: state.track_id,
                    paused: state.paused,
                    volume: state.volume,
                })
            }
        };
        Some(Self {
            device_id: body.device_id,
            label: label.to_owned(),
            kind: body.kind,
            state,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StateView {
    pub track_id: Option<String>,
    pub position_ms: Option<i32>,
    pub paused: bool,
    pub volume: i32,
    /// Age of this report. With `position_ms` it dates a playing position, and
    /// the newest unpaused report is the active player.
    pub state_ago_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceView {
    pub device_id: String,
    pub label: String,
    pub kind: DeviceKind,
    pub is_self: bool,
    /// `None` until the device first reports a state.
    pub state: Option<StateView>,
    pub seen_ago_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PendingCommand {
    pub id: i64,
    pub kind: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReply {
    pub devices: Vec<DeviceView>,
    pub commands: Vec<PendingCommand>,
}

impl SyncReply {
    /// Fast polling only pays while another live device could send a command.
    pub fn poll_hint_ms(&self) -> u64 {
        if self.devices.iter().any(|device| !device.is_self) {
            BUSY_POLL_MS
        } else {
            IDLE_POLL_MS
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncOutcome {
    Synced(SyncReply),
    /// The same device synced again within 250 ms; nothing was written.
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
    /// `body` is the raw request body. Each kind takes exactly its own args.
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
                    && transfer.queue.len() <= MAX_QUEUE
                    && transfer.queue.iter().all(|id| valid_track_id(id)))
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

    /// The validated args, re-serialized: what is stored is never the raw input.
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

/// One statement: lock the account row, evict dead and surplus devices, then
/// upsert this one. Returns `accounts` (0 when the account is gone or being
/// deleted) and `written` (0 when this device synced under 250 ms ago). The
/// other seven newest live devices stay; this device is always kept.
// Two new devices syncing at once can briefly leave nine rows; the next sync evicts the extra.
pub const UPSERT_SQL: &str = "WITH account AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE), evicted AS (DELETE FROM public.member_devices WHERE user_id = (SELECT id FROM account) AND device_id <> $2 AND device_id NOT IN (SELECT device_id FROM public.member_devices WHERE user_id = $1 AND device_id <> $2 AND seen_at > now() - interval '45 seconds' ORDER BY seen_at DESC, device_id LIMIT 7)), written AS (INSERT INTO public.member_devices AS d (user_id, device_id, label, kind, track_id, position_ms, paused, volume, state_at, seen_at) SELECT id, $2, $3, $4, $6, $7, $8, $9, CASE WHEN $5 THEN now() END, now() FROM account ON CONFLICT (user_id, device_id) DO UPDATE SET label = EXCLUDED.label, kind = EXCLUDED.kind, seen_at = EXCLUDED.seen_at, track_id = CASE WHEN $5 THEN EXCLUDED.track_id ELSE d.track_id END, position_ms = CASE WHEN $5 THEN EXCLUDED.position_ms ELSE d.position_ms END, paused = CASE WHEN $5 THEN EXCLUDED.paused ELSE d.paused END, volume = CASE WHEN $5 THEN EXCLUDED.volume ELSE d.volume END, state_at = CASE WHEN $5 THEN EXCLUDED.state_at ELSE d.state_at END WHERE d.seen_at <= now() - interval '250 milliseconds' RETURNING 1) SELECT (SELECT count(*) FROM account) AS accounts, (SELECT count(*) FROM written) AS written";

/// The member's live devices.
pub const LIST_SQL: &str = "SELECT device_id, label, kind, track_id, position_ms, paused, volume::int4 AS volume, device_id = $2 AS is_self, GREATEST(0, (EXTRACT(EPOCH FROM now() - seen_at) * 1000)::bigint) AS seen_ago_ms, CASE WHEN state_at IS NULL THEN NULL ELSE GREATEST(0, (EXTRACT(EPOCH FROM now() - state_at) * 1000)::bigint) END AS state_ago_ms FROM public.member_devices WHERE user_id = $1 AND seen_at > now() - interval '45 seconds' ORDER BY device_id";

/// Delete this device's mailbox and the member's expired commands, and return
/// the fresh ones for this device.
pub const POP_SQL: &str = "WITH popped AS (DELETE FROM public.device_commands WHERE user_id = $1 AND (target_device_id = $2 OR created_at <= now() - interval '30 seconds') RETURNING id, target_device_id, kind, args::text AS args, created_at) SELECT id, kind, args FROM popped WHERE target_device_id = $2 AND created_at > now() - interval '30 seconds' ORDER BY id";

/// Queue one command for a live device of the same member; no row back means
/// the target is not theirs or not live. Expired commands are purged here.
pub const COMMAND_SQL: &str = "WITH account AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), purged AS (DELETE FROM public.device_commands WHERE user_id = $1 AND created_at <= now() - interval '30 seconds') INSERT INTO public.device_commands (user_id, target_device_id, kind, args, created_at) SELECT d.user_id, d.device_id, $3, $4::jsonb, now() FROM public.member_devices d JOIN account ON account.id = d.user_id WHERE d.device_id = $2 AND d.seen_at > now() - interval '45 seconds' RETURNING id";

pub const REMOVE_SQL: &str =
    "DELETE FROM public.member_devices WHERE user_id = $1 AND device_id = $2";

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
        let full: Vec<String> = (0..100).map(|n| format!("t{n}")).collect();
        let over: Vec<String> = (0..101).map(|n| format!("t{n}")).collect();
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
    fn poll_hint_is_fast_only_beside_another_device() {
        let device = |is_self| DeviceView {
            device_id: "d".into(),
            label: "l".into(),
            kind: DeviceKind::Phone,
            is_self,
            state: None,
            seen_ago_ms: 0,
        };
        let reply = |devices| SyncReply {
            devices,
            commands: Vec::new(),
        };
        assert_eq!(reply(vec![]).poll_hint_ms(), IDLE_POLL_MS);
        assert_eq!(reply(vec![device(true)]).poll_hint_ms(), IDLE_POLL_MS);
        assert_eq!(
            reply(vec![device(true), device(false)]).poll_hint_ms(),
            BUSY_POLL_MS
        );
    }
}
