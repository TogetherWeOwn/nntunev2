//! Inert store-facing preference and history row representations.

/// Read the exact resolved identity; callers filter expired snoozes when presenting taste.
pub fn taste_get_statement() -> &'static str {
    "SELECT kind, target_id, signal, snooze_until, created_at, updated_at FROM public.account_taste WHERE user_id = $1 AND kind = $2 AND target_id = $3"
}

pub fn taste_list_statement() -> &'static str {
    "SELECT kind, target_id, signal, snooze_until, created_at, updated_at FROM public.account_taste WHERE user_id = $1 AND (signal <> 'snooze' OR snooze_until > $2) ORDER BY updated_at DESC LIMIT 500"
}

/// Bounded owner-scoped likes collection.
pub fn likes_list_statement() -> &'static str {
    "SELECT created_at, kind, target_id FROM public.account_taste WHERE user_id = $1 AND signal = 'love' ORDER BY created_at DESC LIMIT 500"
}

/// Upsert under the account deletion fence, preserving a replayed love's timestamp.
/// Adapted from the preference writer in PR #982.
pub fn taste_upsert_statement() -> &'static str {
    "INSERT INTO public.account_taste (user_id, kind, target_id, signal, snooze_until, created_at, updated_at) SELECT $1, $2, $3, $4, $5, $6, $6 FROM (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence ON CONFLICT (user_id, kind, target_id) DO UPDATE SET signal = EXCLUDED.signal, snooze_until = EXCLUDED.snooze_until, created_at = CASE WHEN EXCLUDED.signal = 'love' AND account_taste.signal <> 'love' THEN EXCLUDED.created_at ELSE account_taste.created_at END, updated_at = EXCLUDED.updated_at RETURNING kind, target_id, signal, snooze_until, created_at, updated_at"
}

/// Report whether the fenced import inserted or converted a row. The conflict
/// predicate sees the locked row, and replay updates neither timestamp.
pub fn import_like_statement() -> &'static str {
    "WITH writer_fence AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), added AS (INSERT INTO public.account_taste AS taste (user_id, kind, target_id, signal, snooze_until, created_at, updated_at) SELECT id, $2, $3, 'love', NULL, $4, $4 FROM writer_fence ON CONFLICT (user_id, kind, target_id) DO UPDATE SET signal = EXCLUDED.signal, snooze_until = NULL, created_at = EXCLUDED.created_at, updated_at = EXCLUDED.updated_at WHERE taste.signal <> 'love' RETURNING 1) SELECT EXISTS (SELECT 1 FROM added) FROM writer_fence"
}

/// Delete an exact row while holding the same account fence as the writer.
/// The final row distinguishes an absent account from an absent preference.
pub fn taste_delete_statement() -> &'static str {
    "WITH writer_fence AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), deleted AS (DELETE FROM public.account_taste AS taste USING writer_fence WHERE taste.user_id = writer_fence.id AND taste.kind = $2 AND taste.target_id = $3 AND (NOT $4 OR taste.signal = 'love') RETURNING 1) SELECT EXISTS (SELECT 1 FROM deleted) FROM writer_fence"
}

/// Inert exact-owner idempotent mark, adapted from the private-play writer in
/// PR #982. The account fence yields no row for a missing or deleting owner;
/// a replay inserts nothing and keeps the first mark. A mark is never
/// authority to issue a grant.
pub fn private_play_mark_statement() -> &'static str {
    "WITH writer_fence AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), inserted AS (INSERT INTO public.private_plays (user_id, play_key, marked_at) SELECT id, $2, $3 FROM writer_fence ON CONFLICT (user_id, play_key) DO NOTHING RETURNING 1) SELECT EXISTS (SELECT 1 FROM inserted) FROM writer_fence"
}

/// Inert exact-owner observation, adapted from PR #982; not authority to issue.
pub fn private_play_probe_statement() -> &'static str {
    "SELECT EXISTS (SELECT 1 FROM public.private_plays WHERE user_id = $1 AND play_key = $2) FROM public.users WHERE id = $1 AND deleting_at IS NULL"
}

/// Observation only: activation must recheck after acquiring the account fence.
pub fn private_session_active_statement() -> &'static str {
    "SELECT EXISTS (SELECT 1 FROM public.private_sessions WHERE user_id = $1 AND session_id = $2 AND expires_at > EXTRACT(EPOCH FROM statement_timestamp())) FROM public.users WHERE id = $1 AND deleting_at IS NULL AND char_length($2) BETWEEN 1 AND 128"
}

pub fn private_session_upsert_statement() -> &'static str {
    "INSERT INTO public.private_sessions (user_id, session_id, expires_at) VALUES ($1, $2, $3) ON CONFLICT (user_id, session_id) DO UPDATE SET expires_at = EXCLUDED.expires_at"
}

/// A member who never saved a choice reads the default, true.
pub fn show_unavailable_statement() -> &'static str {
    "SELECT COALESCE((SELECT show_unavailable FROM public.member_settings WHERE user_id = $1), TRUE) AS show_unavailable"
}

/// One row back when the account exists and is not being deleted.
pub fn put_show_unavailable_statement() -> &'static str {
    "WITH account AS (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE) INSERT INTO public.member_settings (user_id, show_unavailable, updated_at) SELECT id, $2, $3 FROM account ON CONFLICT (user_id) DO UPDATE SET show_unavailable = EXCLUDED.show_unavailable, updated_at = EXCLUDED.updated_at RETURNING user_id"
}

/// Most rows a member can hold across songs and artists.
pub const HIDDEN_LIMIT: usize = 5000;

/// Newest first, bounded by `HIDDEN_LIMIT`.
pub fn hidden_list_statement() -> &'static str {
    "SELECT kind, mbid::text AS mbid, title, artist FROM public.member_hidden WHERE user_id = $1 ORDER BY created_at DESC, mbid LIMIT 5000"
}

/// Params: user, kind, mbid, title, artist, limit, now. No row back when the
/// account is missing or deleting; `saved` is false when the member is at the
/// limit and this is a new row. A repeat keeps the first `created_at`.
pub fn hidden_put_statement() -> &'static str {
    "WITH account AS (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE), room AS (SELECT EXISTS (SELECT 1 FROM public.member_hidden WHERE user_id = $1 AND kind = $2 AND mbid = $3::uuid) OR (SELECT count(*) FROM public.member_hidden WHERE user_id = $1) < $6 AS ok), saved AS (INSERT INTO public.member_hidden (user_id, kind, mbid, title, artist, created_at) SELECT account.id, $2, $3::uuid, $4, $5, $7 FROM account, room WHERE room.ok ON CONFLICT (user_id, kind, mbid) DO UPDATE SET title = EXCLUDED.title, artist = EXCLUDED.artist RETURNING 1) SELECT EXISTS (SELECT 1 FROM saved) AS saved FROM account"
}

/// One row back when the account exists, whether or not the item was there.
pub fn hidden_delete_statement() -> &'static str {
    "WITH account AS (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE), removed AS (DELETE FROM public.member_hidden AS hidden USING account WHERE hidden.user_id = account.id AND hidden.kind = $2 AND hidden.mbid = $3::uuid RETURNING 1) SELECT EXISTS (SELECT 1 FROM removed) AS removed FROM account"
}

/// Most rows a member can hold across songs and artists.
pub const HIDDEN_LIMIT: usize = 5000;

/// Newest first, bounded by `HIDDEN_LIMIT`.
pub fn hidden_list_statement() -> &'static str {
    "SELECT kind, mbid::text AS mbid, title, artist FROM public.member_hidden WHERE user_id = $1 ORDER BY created_at DESC, mbid LIMIT 5000"
}

/// Params: user, kind, mbid, title, artist, limit, now. No row back when the
/// account is missing or deleting; `saved` is false when the member is at the
/// limit and this is a new row. A repeat keeps the first `created_at`.
pub fn hidden_put_statement() -> &'static str {
    "WITH account AS (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE), room AS (SELECT EXISTS (SELECT 1 FROM public.member_hidden WHERE user_id = $1 AND kind = $2 AND mbid = $3::uuid) OR (SELECT count(*) FROM public.member_hidden WHERE user_id = $1) < $6 AS ok), saved AS (INSERT INTO public.member_hidden (user_id, kind, mbid, title, artist, created_at) SELECT account.id, $2, $3::uuid, $4, $5, $7 FROM account, room WHERE room.ok ON CONFLICT (user_id, kind, mbid) DO UPDATE SET title = EXCLUDED.title, artist = EXCLUDED.artist RETURNING 1) SELECT EXISTS (SELECT 1 FROM saved) AS saved FROM account"
}

/// One row back when the account exists, whether or not the item was there.
pub fn hidden_delete_statement() -> &'static str {
    "WITH account AS (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE), removed AS (DELETE FROM public.member_hidden AS hidden USING account WHERE hidden.user_id = account.id AND hidden.kind = $2 AND hidden.mbid = $3::uuid RETURNING 1) SELECT EXISTS (SELECT 1 FROM removed) AS removed FROM account"
}

pub fn private_session_delete_statement() -> &'static str {
    "DELETE FROM public.private_sessions WHERE user_id = $1 AND session_id = $2"
}

/// Bounded metered plays with identities bound to their ledger owner and track.
/// Adapted from the history reader in PR #982; invalid identities are filtered
/// before the limit so they cannot displace valid recent plays.
pub fn history_list_statement() -> &'static str {
    "SELECT idempotency_key, track_id, recorded_at, stream_seconds::bigint AS stream_seconds FROM public.stream_play_ledger AS ledger WHERE user_id = $1 AND bytes_served > 0 AND user_id COLLATE \"C\" ~ '^[A-Za-z0-9_-]+$' AND track_id COLLATE \"C\" ~ '^[A-Za-z0-9_-]+$' AND octet_length(user_id) <= 128 AND octet_length(track_id) <= 512 AND split_part(idempotency_key, ':', 4) COLLATE \"C\" ~ '^[A-Za-z0-9_-]+$' AND octet_length(split_part(idempotency_key, ':', 4)) <= 512 AND idempotency_key = 'play:' || user_id || ':' || track_id || ':' || split_part(idempotency_key, ':', 4) AND NOT EXISTS (SELECT 1 FROM public.private_plays AS private WHERE private.user_id = ledger.user_id AND private.play_key = ledger.idempotency_key) ORDER BY recorded_at DESC, idempotency_key COLLATE \"C\" DESC LIMIT 50"
}

/// A taste row as returned by a store; its fields are not validated here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TasteDbRow {
    pub kind: String,
    pub target_id: String,
    pub signal: String,
    pub snooze_until: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Projection and wire shape of one item in GET /v1/me/likes.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct LikeRow {
    pub created_at: i64,
    pub kind: String,
    pub target_id: String,
}

/// A history row as returned by a store; its fields are not validated here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryDbRow {
    pub play_id: String,
    pub track_id: String,
    pub played_at: i64,
    pub stream_seconds: i64,
}

/// Most items one member keeps saved.
pub const LIBRARY_MAX_ITEMS: i64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryKind {
    Album,
    Artist,
    Playlist,
}

impl LibraryKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "album" => Some(Self::Album),
            "artist" => Some(Self::Artist),
            "playlist" => Some(Self::Playlist),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Album => "album",
            Self::Artist => "artist",
            Self::Playlist => "playlist",
        }
    }
}

/// An account library item as stored and as sent on the wire. Only playlists
/// carry `track_ids`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LibraryItem {
    pub kind: LibraryKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub art_path: Option<String>,
    pub saved_at: i64,
    pub pinned_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_ids: Option<Vec<String>>,
}

/// An item to save. `saved_at` is the client's time on import and the database
/// clock when absent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LibraryDraft {
    pub kind: LibraryKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub art_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_ids: Option<Vec<String>>,
}

macro_rules! library_columns {
    () => {
        "kind, item_id, title, subtitle, art_path, saved_at, pinned_at, track_ids"
    };
}

/// Milliseconds since the epoch on the database clock.
macro_rules! library_now_ms {
    () => {
        "(EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint"
    };
}

pub fn library_list_statement() -> &'static str {
    concat!(
        "SELECT ",
        library_columns!(),
        " FROM public.member_library_items WHERE user_id = $1 ORDER BY saved_at DESC, kind, item_id LIMIT 500"
    )
}

/// Serializes one member's library writers; no row means the account is gone or being deleted.
pub fn library_account_fence_statement() -> &'static str {
    "SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE"
}

/// `$1` user, `$2` kind, `$3` id, `$4` title, `$5` subtitle, `$6` art path,
/// `$7` track ids, `$8` saved-at override, `$9` cap. Saving again keeps
/// `saved_at` and `pinned_at`; no row back means a new item at the cap.
pub fn library_save_statement() -> &'static str {
    concat!(
        "INSERT INTO public.member_library_items (user_id, kind, item_id, title, subtitle, art_path, track_ids, saved_at) SELECT $1, $2, $3, $4, $5, $6, $7, COALESCE($8, ",
        library_now_ms!(),
        ") WHERE EXISTS (SELECT 1 FROM public.member_library_items WHERE user_id = $1 AND kind = $2 AND item_id = $3) OR (SELECT count(*) FROM public.member_library_items WHERE user_id = $1) < $9 ON CONFLICT (user_id, kind, item_id) DO UPDATE SET title = EXCLUDED.title, subtitle = EXCLUDED.subtitle, art_path = EXCLUDED.art_path, track_ids = EXCLUDED.track_ids RETURNING ",
        library_columns!()
    )
}

/// `$1` user, `$2` the drafts as a JSON array, `$3` cap. Inserts only what is
/// absent, newest first, up to the cap; an existing row is never touched.
pub fn library_import_statement() -> &'static str {
    "INSERT INTO public.member_library_items (user_id, kind, item_id, title, subtitle, art_path, track_ids, saved_at) SELECT $1, draft.kind, draft.id, draft.title, draft.subtitle, draft.art_path, CASE WHEN draft.track_ids IS NULL THEN NULL ELSE ARRAY(SELECT jsonb_array_elements_text(draft.track_ids)) END, draft.saved_at FROM jsonb_to_recordset($2::text::jsonb) AS draft(kind text, id text, title text, subtitle text, art_path text, saved_at bigint, track_ids jsonb) WHERE NOT EXISTS (SELECT 1 FROM public.member_library_items AS held WHERE held.user_id = $1 AND held.kind = draft.kind AND held.item_id = draft.id) ORDER BY draft.saved_at DESC LIMIT GREATEST($3 - (SELECT count(*) FROM public.member_library_items WHERE user_id = $1), 0)"
}

pub fn library_remove_statement() -> &'static str {
    "DELETE FROM public.member_library_items WHERE user_id = $1 AND kind = $2 AND item_id = $3"
}

/// Pinning an already pinned item keeps its `pinned_at`.
pub fn library_pin_statement() -> &'static str {
    concat!(
        "UPDATE public.member_library_items SET pinned_at = CASE WHEN $4 THEN COALESCE(pinned_at, ",
        library_now_ms!(),
        ") END WHERE user_id = $1 AND kind = $2 AND item_id = $3 RETURNING ",
        library_columns!()
    )
}

/// What a member can hide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HiddenKind {
    Track,
    Artist,
}

impl HiddenKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Artist => "artist",
        }
    }
}

/// One hidden item as a store returns it; `artist` is empty for an artist row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenRow {
    pub kind: String,
    pub mbid: String,
    pub title: String,
    pub artist: String,
}
