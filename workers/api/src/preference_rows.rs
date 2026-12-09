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

const SETTINGS_COLUMNS: &str = "show_unavailable, tailored_recommendations, streaming_quality, mono_audio, country, to_char(birthday, 'YYYY-MM-DD') AS birthday, gender, email_news, email_new_music, autoplay";

/// No row means every default (`MemberSettings::default`).
pub fn member_settings_statement() -> String {
    format!("SELECT {SETTINGS_COLUMNS} FROM public.member_settings WHERE user_id = $1")
}

/// Partial upsert under the account fence: a NULL value keeps the stored
/// column, and a nullable column's `set_*` flag says whether the NULL clears
/// it. One row back when the account exists and is not being deleted. Params:
/// $1 user, $2 now, $3..$8 the plain columns, then a value and a flag each
/// for country, birthday and gender, then autoplay ($15).
pub fn put_member_settings_statement() -> String {
    format!(
        "WITH account AS (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE) \
         INSERT INTO public.member_settings AS m (user_id, updated_at, show_unavailable, tailored_recommendations, streaming_quality, mono_audio, email_news, email_new_music, country, birthday, gender, autoplay) \
         SELECT id, $2, COALESCE($3, TRUE), COALESCE($4, TRUE), COALESCE($5, 'auto'), COALESCE($6, FALSE), COALESCE($7, FALSE), COALESCE($8, FALSE), $9, $11::text::date, $13, COALESCE($15, TRUE) FROM account \
         ON CONFLICT (user_id) DO UPDATE SET updated_at = EXCLUDED.updated_at, \
         show_unavailable = COALESCE($3, m.show_unavailable), \
         tailored_recommendations = COALESCE($4, m.tailored_recommendations), \
         streaming_quality = COALESCE($5, m.streaming_quality), \
         mono_audio = COALESCE($6, m.mono_audio), \
         email_news = COALESCE($7, m.email_news), \
         email_new_music = COALESCE($8, m.email_new_music), \
         country = CASE WHEN $10 THEN $9 ELSE m.country END, \
         birthday = CASE WHEN $12 THEN $11::text::date ELSE m.birthday END, \
         gender = CASE WHEN $14 THEN $13 ELSE m.gender END, \
         autoplay = COALESCE($15, m.autoplay) \
         RETURNING {SETTINGS_COLUMNS}"
    )
}

/// Rows per exported source; one more is read so an over-limit account fails
/// the whole export instead of being cut short.
pub const EXPORT_MAX_ROWS: i64 = 25_000;

pub fn export_account_statement() -> &'static str {
    "SELECT id, email, created_at, EXTRACT(EPOCH FROM deleting_at)::bigint AS deleting_at FROM public.users WHERE id = $1"
}

pub fn export_sign_in_methods_statement() -> &'static str {
    "SELECT cred_id, registered_at, sign_count FROM public.webauthn_credentials WHERE user_id = $1 ORDER BY registered_at, cred_id LIMIT 25001"
}

pub fn export_likes_statement() -> &'static str {
    "SELECT created_at, kind, target_id FROM public.account_taste WHERE user_id = $1 AND signal = 'love' ORDER BY created_at DESC, kind, target_id LIMIT 25001"
}

pub fn export_listens_statement() -> &'static str {
    "SELECT playback_id, track_id, event, recorded_at FROM public.listen_events WHERE user_id = $1 ORDER BY id DESC LIMIT 25001"
}

/// Saved items plus the member's own playlists. Counts each item and each track id it holds toward the row cap: the query
/// stops after the first item that crosses it, so an over-limit library is read
/// just far enough for the export to refuse it.
pub fn export_saved_statement() -> &'static str {
    "SELECT kind, item_id, title, subtitle, art_path, track_ids, saved_at, pinned_at FROM (SELECT kind, item_id, title, subtitle, art_path, array_to_string(track_ids, chr(31)) AS track_ids, saved_at, pinned_at, sum(1 + COALESCE(cardinality(track_ids), 0)) OVER (ORDER BY saved_at DESC, kind, item_id) - (1 + COALESCE(cardinality(track_ids), 0)) AS held FROM (SELECT kind, item_id, title, subtitle, art_path, track_ids, saved_at, pinned_at FROM public.member_library_items WHERE user_id = $1 UNION ALL SELECT 'playlist', p.id, p.name, p.description, NULL::text, ARRAY(SELECT t.track_mbid FROM public.member_playlist_tracks t WHERE t.playlist_id = p.id ORDER BY t.position), p.created_at * 1000, NULL::bigint FROM public.member_playlists p WHERE p.user_id = $1) AS items) AS counted WHERE held <= 25000 ORDER BY saved_at DESC, kind, item_id"
}

pub fn export_hidden_statement() -> &'static str {
    "SELECT kind, mbid::text AS mbid, title, artist, created_at FROM public.member_hidden WHERE user_id = $1 ORDER BY created_at DESC, kind, mbid LIMIT 25001"
}

/// Every signal but `love`, which the likes source already carries.
pub fn export_signals_statement() -> &'static str {
    "SELECT kind, target_id, signal, snooze_until, created_at, updated_at FROM public.account_taste WHERE user_id = $1 AND signal <> 'love' ORDER BY updated_at DESC, kind, target_id LIMIT 25001"
}

pub const TASTE_EXCLUSIONS_MAX: i64 = 1000;

pub fn taste_exclusions_list_statement() -> &'static str {
    "SELECT kind, target_id, created_at FROM public.taste_exclusions WHERE user_id = $1 ORDER BY created_at DESC, target_id LIMIT 1000"
}

/// Locks the account row so the cap check below cannot race another writer.
pub fn taste_exclusion_fence_statement() -> &'static str {
    "SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE"
}

/// Idempotent: an existing row comes back unchanged. No row back means the
/// member already holds the cap.
pub fn taste_exclusion_put_statement() -> &'static str {
    "WITH existing AS (SELECT kind, target_id, created_at FROM public.taste_exclusions WHERE user_id = $1 AND kind = $2 AND target_id = $3), inserted AS (INSERT INTO public.taste_exclusions (user_id, kind, target_id, created_at) SELECT $1, $2, $3, $4 WHERE NOT EXISTS (SELECT 1 FROM existing) AND (SELECT count(*) FROM public.taste_exclusions WHERE user_id = $1) < 1000 RETURNING kind, target_id, created_at) SELECT kind, target_id, created_at FROM existing UNION ALL SELECT kind, target_id, created_at FROM inserted"
}

/// The final row distinguishes an absent account from an absent exclusion.
pub fn taste_exclusion_delete_statement() -> &'static str {
    "WITH writer_fence AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), deleted AS (DELETE FROM public.taste_exclusions AS e USING writer_fence WHERE e.user_id = writer_fence.id AND e.kind = $2 AND e.target_id = $3 RETURNING 1) SELECT EXISTS (SELECT 1 FROM deleted) FROM writer_fence"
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamingQuality {
    Auto,
    Lossless,
    DataSaver,
}

impl StreamingQuality {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Lossless => "lossless",
            Self::DataSaver => "data_saver",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Auto, Self::Lossless, Self::DataSaver]
            .into_iter()
            .find(|q| q.as_str() == value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gender {
    Woman,
    Man,
    NonBinary,
    SomethingElse,
    PreferNotToSay,
}

impl Gender {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Woman => "woman",
            Self::Man => "man",
            Self::NonBinary => "non_binary",
            Self::SomethingElse => "something_else",
            Self::PreferNotToSay => "prefer_not_to_say",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Woman,
            Self::Man,
            Self::NonBinary,
            Self::SomethingElse,
            Self::PreferNotToSay,
        ]
        .into_iter()
        .find(|g| g.as_str() == value)
    }
}

/// Everything `GET /v1/me/settings` returns; the defaults are what a member
/// who never saved anything sees. Add a column here, in the two statements
/// above, `SettingsPatch` and the store row mapping.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MemberSettings {
    pub show_unavailable: bool,
    pub tailored_recommendations: bool,
    pub streaming_quality: StreamingQuality,
    pub mono_audio: bool,
    pub country: Option<String>,
    pub birthday: Option<String>,
    pub gender: Option<Gender>,
    pub email_news: bool,
    pub email_new_music: bool,
    pub autoplay: bool,
}

impl Default for MemberSettings {
    fn default() -> Self {
        Self {
            show_unavailable: true,
            tailored_recommendations: true,
            streaming_quality: StreamingQuality::Auto,
            mono_audio: false,
            country: None,
            birthday: None,
            gender: None,
            email_news: false,
            email_new_music: false,
            autoplay: true,
        }
    }
}

/// A validated partial update. `None` leaves a column alone; for the nullable
/// columns `Some(None)` clears it. Build it with `member_settings::parse_patch`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsPatch {
    pub show_unavailable: Option<bool>,
    pub tailored_recommendations: Option<bool>,
    pub streaming_quality: Option<StreamingQuality>,
    pub mono_audio: Option<bool>,
    pub country: Option<Option<String>>,
    pub birthday: Option<Option<String>>,
    pub gender: Option<Option<Gender>>,
    pub email_news: Option<bool>,
    pub email_new_music: Option<bool>,
    pub autoplay: Option<bool>,
}

impl SettingsPatch {
    /// Apply to a settings value, as the saved row would after the upsert.
    pub fn apply(&self, settings: &mut MemberSettings) {
        macro_rules! set {
            ($($field:ident),*) => {$(
                if let Some(value) = self.$field.clone() {
                    settings.$field = value;
                }
            )*};
        }
        set!(
            show_unavailable,
            tailored_recommendations,
            streaming_quality,
            mono_audio,
            country,
            birthday,
            gender,
            email_news,
            email_new_music,
            autoplay
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclusionKind {
    Track,
    Playlist,
}

impl ExclusionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Playlist => "playlist",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Track, Self::Playlist]
            .into_iter()
            .find(|k| k.as_str() == value)
    }
}

/// One taste exclusion as stored and as returned on the wire.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ExclusionRow {
    pub kind: String,
    pub target_id: String,
    pub created_at: i64,
}

pub struct ExportAccount {
    pub id: String,
    pub email: String,
    pub created_at: i64,
    pub deleting_at: Option<i64>,
}

pub struct ExportSignInMethod {
    pub cred_id: String,
    pub registered_at: i64,
    pub sign_count: i64,
}

pub struct ExportListen {
    pub playback_id: String,
    pub track_id: String,
    pub event: String,
    pub recorded_at: i64,
}

/// A saved album, followed artist or saved playlist; times are milliseconds.
pub struct ExportSaved {
    pub kind: String,
    pub item_id: String,
    pub title: String,
    pub subtitle: String,
    pub art_path: Option<String>,
    pub track_ids: Vec<String>,
    pub saved_at: i64,
    pub pinned_at: Option<i64>,
}

pub struct ExportHidden {
    pub kind: String,
    pub mbid: String,
    pub title: String,
    pub artist: String,
    pub created_at: i64,
}

/// One consistent read of what the server holds for a member. Never holds a
/// secret, a session or another member's row.
pub struct AccountExportData {
    pub account: ExportAccount,
    pub sign_in_methods: Vec<ExportSignInMethod>,
    pub likes: Vec<LikeRow>,
    pub listens: Vec<ExportListen>,
    pub settings: MemberSettings,
    pub exclusions: Vec<ExclusionRow>,
    pub saved: Vec<ExportSaved>,
    pub hidden: Vec<ExportHidden>,
    pub signals: Vec<TasteDbRow>,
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
