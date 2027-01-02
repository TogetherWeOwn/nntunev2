pub fn taste_get_statement() -> &'static str {
    "SELECT kind, target_id, signal, snooze_until, created_at, updated_at FROM public.account_taste WHERE user_id = $1 AND kind = $2 AND target_id = $3"
}

pub fn taste_list_statement() -> &'static str {
    "SELECT kind, target_id, signal, snooze_until, created_at, updated_at FROM public.account_taste WHERE user_id = $1 AND (signal <> 'snooze' OR snooze_until > $2) ORDER BY updated_at DESC LIMIT 500"
}

pub fn likes_list_statement() -> &'static str {
    "SELECT created_at, kind, target_id, release_mbid, medium_no, track_no FROM public.account_taste WHERE user_id = $1 AND signal = 'love' ORDER BY created_at DESC LIMIT 500"
}

/// Likes a track. `$4` is the published copy the member liked: its release and place become the
/// like's edition, and a copy that is not of this recording writes nothing. With no copy the
/// like keeps the edition it has, or none.
pub fn like_track_statement() -> &'static str {
    "WITH copy AS (SELECT t.release_id::text AS release_mbid, t.medium_no::smallint AS medium_no, t.track_no::smallint AS track_no FROM public.tracks t WHERE t.id = $4::text::uuid AND t.mbid::text = lower($2)) INSERT INTO public.account_taste AS taste (user_id, kind, target_id, signal, snooze_until, created_at, updated_at, release_mbid, medium_no, track_no) SELECT writer_fence.id, 'track', $2, 'love', NULL, $3, $3, copy.release_mbid, copy.medium_no, copy.track_no FROM (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence LEFT JOIN copy ON true WHERE $4::text IS NULL OR copy.release_mbid IS NOT NULL ON CONFLICT (user_id, kind, target_id) DO UPDATE SET signal = 'love', snooze_until = NULL, created_at = CASE WHEN taste.signal <> 'love' THEN EXCLUDED.created_at ELSE taste.created_at END, updated_at = EXCLUDED.updated_at, release_mbid = CASE WHEN $4::text IS NULL THEN taste.release_mbid ELSE EXCLUDED.release_mbid END, medium_no = CASE WHEN $4::text IS NULL THEN taste.medium_no ELSE EXCLUDED.medium_no END, track_no = CASE WHEN $4::text IS NULL THEN taste.track_no ELSE EXCLUDED.track_no END RETURNING created_at"
}

pub fn taste_upsert_statement() -> &'static str {
    "INSERT INTO public.account_taste (user_id, kind, target_id, signal, snooze_until, created_at, updated_at) SELECT $1, $2, $3, $4, $5, $6, $6 FROM (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE) AS writer_fence ON CONFLICT (user_id, kind, target_id) DO UPDATE SET signal = EXCLUDED.signal, snooze_until = EXCLUDED.snooze_until, created_at = CASE WHEN EXCLUDED.signal = 'love' AND account_taste.signal <> 'love' THEN EXCLUDED.created_at ELSE account_taste.created_at END, updated_at = EXCLUDED.updated_at RETURNING kind, target_id, signal, snooze_until, created_at, updated_at"
}

pub fn import_like_statement() -> &'static str {
    "WITH writer_fence AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), added AS (INSERT INTO public.account_taste AS taste (user_id, kind, target_id, signal, snooze_until, created_at, updated_at) SELECT id, $2, $3, 'love', NULL, $4, $4 FROM writer_fence ON CONFLICT (user_id, kind, target_id) DO UPDATE SET signal = EXCLUDED.signal, snooze_until = NULL, created_at = EXCLUDED.created_at, updated_at = EXCLUDED.updated_at WHERE taste.signal <> 'love' RETURNING 1) SELECT EXISTS (SELECT 1 FROM added) FROM writer_fence"
}

pub fn taste_delete_statement() -> &'static str {
    "WITH writer_fence AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), deleted AS (DELETE FROM public.account_taste AS taste USING writer_fence WHERE taste.user_id = writer_fence.id AND taste.kind = $2 AND taste.target_id = $3 AND (NOT $4 OR taste.signal = 'love') RETURNING 1) SELECT EXISTS (SELECT 1 FROM deleted) FROM writer_fence"
}

pub fn private_play_mark_statement() -> &'static str {
    "WITH writer_fence AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), inserted AS (INSERT INTO public.private_plays (user_id, play_key, marked_at) SELECT id, $2, $3 FROM writer_fence ON CONFLICT (user_id, play_key) DO NOTHING RETURNING 1) SELECT EXISTS (SELECT 1 FROM inserted) FROM writer_fence"
}

pub fn private_play_probe_statement() -> &'static str {
    "SELECT EXISTS (SELECT 1 FROM public.private_plays WHERE user_id = $1 AND play_key = $2) FROM public.users WHERE id = $1 AND deleting_at IS NULL"
}

pub fn private_session_active_statement() -> &'static str {
    "SELECT EXISTS (SELECT 1 FROM public.private_sessions WHERE user_id = $1 AND session_id = $2 AND expires_at > EXTRACT(EPOCH FROM statement_timestamp())) FROM public.users WHERE id = $1 AND deleting_at IS NULL AND char_length($2) BETWEEN 1 AND 128"
}

pub fn private_session_upsert_statement() -> &'static str {
    "INSERT INTO public.private_sessions (user_id, session_id, expires_at) VALUES ($1, $2, $3) ON CONFLICT (user_id, session_id) DO UPDATE SET expires_at = EXCLUDED.expires_at"
}

const SETTINGS_COLUMNS: &str = "show_unavailable, tailored_recommendations, streaming_quality, mono_audio, country, to_char(birthday, 'YYYY-MM-DD') AS birthday, gender, email_news, email_new_music, autoplay";

pub fn member_settings_statement() -> String {
    format!("SELECT {SETTINGS_COLUMNS} FROM public.member_settings WHERE user_id = $1")
}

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

pub const EXPORT_MAX_ROWS: i64 = 25_000;

pub fn export_account_statement() -> &'static str {
    "SELECT id, email, created_at, EXTRACT(EPOCH FROM deleting_at)::bigint AS deleting_at FROM public.users WHERE id = $1"
}

pub fn export_sign_in_methods_statement() -> &'static str {
    "SELECT cred_id, registered_at, sign_count FROM public.webauthn_credentials WHERE user_id = $1 ORDER BY registered_at, cred_id LIMIT 25001"
}

pub fn export_likes_statement() -> &'static str {
    "SELECT created_at, kind, target_id, release_mbid, medium_no, track_no FROM public.account_taste WHERE user_id = $1 AND signal = 'love' ORDER BY created_at DESC, kind, target_id LIMIT 25001"
}

pub fn export_listens_statement() -> &'static str {
    "SELECT playback_id, track_id, event, recorded_at FROM public.listen_events WHERE user_id = $1 ORDER BY id DESC LIMIT 25001"
}

pub fn export_saved_statement() -> &'static str {
    "SELECT kind, item_id, title, subtitle, art_path, track_ids, saved_at, pinned_at FROM (SELECT kind, item_id, title, subtitle, art_path, array_to_string(track_ids, chr(31)) AS track_ids, saved_at, pinned_at, sum(1 + COALESCE(cardinality(track_ids), 0)) OVER (ORDER BY saved_at DESC, kind, item_id) - (1 + COALESCE(cardinality(track_ids), 0)) AS held FROM (SELECT kind, item_id, title, subtitle, art_path, track_ids, saved_at, pinned_at FROM public.member_library_items WHERE user_id = $1 UNION ALL SELECT 'playlist', p.id, p.name, p.description, NULL::text, ARRAY(SELECT COALESCE(e.track_mbid, concat_ws(' - ', NULLIF(e.artist, ''), e.title)) FROM public.member_playlist_entries e WHERE e.playlist_id = p.id ORDER BY e.position, e.is_slot, e.id), p.created_at * 1000, NULL::bigint FROM public.member_playlists p WHERE p.user_id = $1) AS items) AS counted WHERE held <= 25000 ORDER BY saved_at DESC, kind, item_id"
}

pub fn export_hidden_statement() -> &'static str {
    "SELECT kind, mbid::text AS mbid, title, artist, created_at FROM public.member_hidden WHERE user_id = $1 ORDER BY created_at DESC, kind, mbid LIMIT 25001"
}

pub fn export_signals_statement() -> &'static str {
    "SELECT kind, target_id, signal, snooze_until, created_at, updated_at FROM public.account_taste WHERE user_id = $1 AND signal <> 'love' ORDER BY updated_at DESC, kind, target_id LIMIT 25001"
}

pub const TASTE_EXCLUSIONS_MAX: i64 = 1000;

pub fn taste_exclusions_list_statement() -> &'static str {
    "SELECT kind, target_id, created_at FROM public.taste_exclusions WHERE user_id = $1 ORDER BY created_at DESC, target_id LIMIT 1000"
}

pub fn taste_exclusion_fence_statement() -> &'static str {
    "SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE"
}

pub fn taste_exclusion_put_statement() -> &'static str {
    "WITH existing AS (SELECT kind, target_id, created_at FROM public.taste_exclusions WHERE user_id = $1 AND kind = $2 AND target_id = $3), inserted AS (INSERT INTO public.taste_exclusions (user_id, kind, target_id, created_at) SELECT $1, $2, $3, $4 WHERE NOT EXISTS (SELECT 1 FROM existing) AND (SELECT count(*) FROM public.taste_exclusions WHERE user_id = $1) < 1000 RETURNING kind, target_id, created_at) SELECT kind, target_id, created_at FROM existing UNION ALL SELECT kind, target_id, created_at FROM inserted"
}

pub fn taste_exclusion_delete_statement() -> &'static str {
    "WITH writer_fence AS MATERIALIZED (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR SHARE), deleted AS (DELETE FROM public.taste_exclusions AS e USING writer_fence WHERE e.user_id = writer_fence.id AND e.kind = $2 AND e.target_id = $3 RETURNING 1) SELECT EXISTS (SELECT 1 FROM deleted) FROM writer_fence"
}

pub const HIDDEN_LIMIT: usize = 5000;

pub fn hidden_list_statement() -> &'static str {
    "SELECT kind, mbid::text AS mbid, title, artist FROM public.member_hidden WHERE user_id = $1 ORDER BY created_at DESC, mbid LIMIT 5000"
}

pub fn hidden_put_statement() -> &'static str {
    "WITH account AS (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE), room AS (SELECT EXISTS (SELECT 1 FROM public.member_hidden WHERE user_id = $1 AND kind = $2 AND mbid = $3::uuid) OR (SELECT count(*) FROM public.member_hidden WHERE user_id = $1) < $6 AS ok), saved AS (INSERT INTO public.member_hidden (user_id, kind, mbid, title, artist, created_at) SELECT account.id, $2, $3::uuid, $4, $5, $7 FROM account, room WHERE room.ok ON CONFLICT (user_id, kind, mbid) DO UPDATE SET title = EXCLUDED.title, artist = EXCLUDED.artist RETURNING 1) SELECT EXISTS (SELECT 1 FROM saved) AS saved FROM account"
}

pub fn hidden_delete_statement() -> &'static str {
    "WITH account AS (SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE), removed AS (DELETE FROM public.member_hidden AS hidden USING account WHERE hidden.user_id = account.id AND hidden.kind = $2 AND hidden.mbid = $3::uuid RETURNING 1) SELECT EXISTS (SELECT 1 FROM removed) AS removed FROM account"
}

pub fn private_session_delete_statement() -> &'static str {
    "DELETE FROM public.private_sessions WHERE user_id = $1 AND session_id = $2"
}

pub fn history_list_statement() -> &'static str {
    "SELECT idempotency_key, track_id, recorded_at, stream_seconds::bigint AS stream_seconds, CASE WHEN track_id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN (SELECT t.mbid::text FROM public.tracks AS t WHERE t.id = ledger.track_id::uuid) END AS recording_mbid FROM public.stream_play_ledger AS ledger WHERE user_id = $1 AND bytes_served > 0 AND user_id COLLATE \"C\" ~ '^[A-Za-z0-9_-]+$' AND track_id COLLATE \"C\" ~ '^[A-Za-z0-9_-]+$' AND octet_length(user_id) <= 128 AND octet_length(track_id) <= 512 AND split_part(idempotency_key, ':', 4) COLLATE \"C\" ~ '^[A-Za-z0-9_-]+$' AND octet_length(split_part(idempotency_key, ':', 4)) <= 512 AND idempotency_key = 'play:' || user_id || ':' || track_id || ':' || split_part(idempotency_key, ':', 4) AND NOT EXISTS (SELECT 1 FROM public.private_plays AS private WHERE private.user_id = ledger.user_id AND private.play_key = ledger.idempotency_key) ORDER BY recorded_at DESC, idempotency_key COLLATE \"C\" DESC LIMIT 50"
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TasteDbRow {
    pub kind: String,
    pub target_id: String,
    pub signal: String,
    pub snooze_until: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct LikeRow {
    pub created_at: i64,
    pub kind: String,
    pub target_id: String,
    /// The edition a song was liked on; none for a like that never named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_mbid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<crate::member_playlists::Place>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryDbRow {
    pub play_id: String,
    pub track_id: String,
    pub recording_mbid: Option<String>,
    pub played_at: i64,
    pub stream_seconds: i64,
}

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

pub fn library_account_fence_statement() -> &'static str {
    "SELECT id FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE"
}

pub fn library_save_statement() -> &'static str {
    concat!(
        "INSERT INTO public.member_library_items (user_id, kind, item_id, title, subtitle, art_path, track_ids, saved_at) SELECT $1, $2, $3, $4, $5, $6, $7, COALESCE($8, ",
        library_now_ms!(),
        ") WHERE EXISTS (SELECT 1 FROM public.member_library_items WHERE user_id = $1 AND kind = $2 AND item_id = $3) OR (SELECT count(*) FROM public.member_library_items WHERE user_id = $1) < $9 ON CONFLICT (user_id, kind, item_id) DO UPDATE SET title = EXCLUDED.title, subtitle = EXCLUDED.subtitle, art_path = EXCLUDED.art_path, track_ids = EXCLUDED.track_ids RETURNING ",
        library_columns!()
    )
}

pub fn library_import_statement() -> &'static str {
    "INSERT INTO public.member_library_items (user_id, kind, item_id, title, subtitle, art_path, track_ids, saved_at) SELECT $1, draft.kind, draft.id, draft.title, draft.subtitle, draft.art_path, CASE WHEN draft.track_ids IS NULL THEN NULL ELSE ARRAY(SELECT jsonb_array_elements_text(draft.track_ids)) END, draft.saved_at FROM jsonb_to_recordset($2::text::jsonb) AS draft(kind text, id text, title text, subtitle text, art_path text, saved_at bigint, track_ids jsonb) WHERE NOT EXISTS (SELECT 1 FROM public.member_library_items AS held WHERE held.user_id = $1 AND held.kind = draft.kind AND held.item_id = draft.id) ORDER BY draft.saved_at DESC LIMIT GREATEST($3 - (SELECT count(*) FROM public.member_library_items WHERE user_id = $1), 0)"
}

pub fn library_remove_statement() -> &'static str {
    "DELETE FROM public.member_library_items WHERE user_id = $1 AND kind = $2 AND item_id = $3"
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenRow {
    pub kind: String,
    pub mbid: String,
    pub title: String,
    pub artist: String,
}
