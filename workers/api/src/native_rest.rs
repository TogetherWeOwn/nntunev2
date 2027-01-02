use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const SCOPE_LIBRARY_READ: &str = "library:read";
pub const SCOPE_PLAYLISTS_WRITE: &str = "playlists:write";
pub const SCOPE_PLAYS_WRITE: &str = "plays:write";
pub const SCOPE_STREAM_READ: &str = "stream:read";
pub const SCOPE_INGEST_SUBMIT: &str = "ingest:submit";
pub const SCOPE_REQUESTS_WRITE: &str = "requests:write";

pub const ALL_SCOPES: [&str; 6] = [
    SCOPE_LIBRARY_READ,
    SCOPE_PLAYLISTS_WRITE,
    SCOPE_PLAYS_WRITE,
    SCOPE_STREAM_READ,
    SCOPE_INGEST_SUBMIT,
    SCOPE_REQUESTS_WRITE,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    LibraryRead,
    PlaylistsWrite,
    PlaysWrite,
    StreamRead,
    IngestSubmit,
    RequestsWrite,
}

impl Scope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Scope::LibraryRead => SCOPE_LIBRARY_READ,
            Scope::PlaylistsWrite => SCOPE_PLAYLISTS_WRITE,
            Scope::PlaysWrite => SCOPE_PLAYS_WRITE,
            Scope::StreamRead => SCOPE_STREAM_READ,
            Scope::IngestSubmit => SCOPE_INGEST_SUBMIT,
            Scope::RequestsWrite => SCOPE_REQUESTS_WRITE,
        }
    }

    pub fn parse(s: &str) -> Option<Scope> {
        match s {
            SCOPE_LIBRARY_READ => Some(Scope::LibraryRead),
            SCOPE_PLAYLISTS_WRITE => Some(Scope::PlaylistsWrite),
            SCOPE_PLAYS_WRITE => Some(Scope::PlaysWrite),
            SCOPE_STREAM_READ => Some(Scope::StreamRead),
            SCOPE_INGEST_SUBMIT => Some(Scope::IngestSubmit),
            SCOPE_REQUESTS_WRITE => Some(Scope::RequestsWrite),
            _ => None,
        }
    }
}

pub const CREDENTIAL_PREFIX: &str = "ntk_";
pub const KEY_PREFIX_LEN: usize = 8;
pub const MAX_CREDENTIAL_TTL_SECS: u64 = 31_536_000;

const SECRET_ENTROPY_BYTES: usize = 32;
const SECRET_ENTROPY_BASE62_LEN: usize = 43;
const ID_BYTES: usize = 16;

const BASE62_ALPHABET: &[u8; 62] =
    b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

fn base62_encode(bytes: &[u8]) -> String {
    let mut num: Vec<u8> = bytes.to_vec();
    let mut out: Vec<u8> = Vec::new();
    let mut start = 0usize;
    while start < num.len() {
        let mut rem: u16 = 0;
        for byte in num.iter_mut().skip(start) {
            let cur = (rem << 8) | u16::from(*byte);
            *byte = (cur / 62) as u8;
            rem = cur % 62;
        }
        out.push(BASE62_ALPHABET[rem as usize]);
        while start < num.len() && num[start] == 0 {
            start += 1;
        }
    }
    out.reverse();
    let mut s = String::from_utf8(out).expect("base62 alphabet is ASCII");
    while s.len() < SECRET_ENTROPY_BASE62_LEN {
        s.insert(0, '0');
    }
    s
}

pub(crate) fn lowercase_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

pub struct Pepper<'a> {
    pub version: u32,
    pub bytes: &'a [u8],
}

impl std::fmt::Debug for Pepper<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pepper")
            .field("version", &self.version)
            .finish()
    }
}

#[derive(Clone)]
pub struct NativeRestRecord {
    pub id: String,
    pub user_id: String,
    pub key_prefix: String,
    pub key_hmac: String,
    pub pepper_version: u32,
    pub scopes: Vec<Scope>,
    pub created_at: u64,
    pub expires_at: u64,
    pub revoked_at: Option<u64>,
}

impl std::fmt::Debug for NativeRestRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeRestRecord")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("key_prefix", &self.key_prefix)
            .field("scopes", &self.scopes)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("revoked_at", &self.revoked_at)
            .finish()
    }
}

pub struct IssuedCredential {
    pub display_once: String,
    pub record: NativeRestRecord,
}

impl std::fmt::Debug for IssuedCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IssuedCredential")
            .field("record", &self.record)
            .finish()
    }
}

pub fn credential_hmac(secret: &str, pepper: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(pepper).expect("HMAC accepts any key length");
    mac.update(secret.as_bytes());
    lowercase_hex(&mac.finalize().into_bytes())
}

fn new_secret() -> Result<String, CredentialError> {
    let entropy = crate::random::secure_random_bytes::<SECRET_ENTROPY_BYTES>()?;
    Ok(format!("{CREDENTIAL_PREFIX}{}", base62_encode(&entropy)))
}

fn new_id() -> Result<String, CredentialError> {
    let bytes = crate::random::secure_random_bytes::<ID_BYTES>()?;
    Ok(crate::b64::encode(&bytes))
}

pub fn issue_credential(
    user_id: &str,
    scopes: &[Scope],
    ttl_secs: u64,
    now: u64,
    pepper: &Pepper<'_>,
) -> Result<IssuedCredential, CredentialError> {
    let display_once = new_secret()?;
    let record = NativeRestRecord {
        id: new_id()?,
        user_id: user_id.to_string(),
        key_prefix: display_once[..CREDENTIAL_PREFIX.len() + KEY_PREFIX_LEN].to_string(),
        key_hmac: credential_hmac(&display_once, pepper.bytes),
        pepper_version: pepper.version,
        scopes: scopes.to_vec(),
        created_at: now,
        expires_at: now.saturating_add(ttl_secs.min(MAX_CREDENTIAL_TTL_SECS)),
        revoked_at: None,
    };
    Ok(IssuedCredential {
        display_once,
        record,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialError {
    Unauthenticated,
    Forbidden,
    RandomnessUnavailable,
}

impl CredentialError {
    pub fn code(&self) -> &'static str {
        match self {
            CredentialError::Unauthenticated => "unauthorized",
            CredentialError::Forbidden => "forbidden",
            CredentialError::RandomnessUnavailable => "service_unavailable",
        }
    }

    pub fn http_status(&self) -> u16 {
        match self {
            CredentialError::Unauthenticated => 401,
            CredentialError::Forbidden => 403,
            CredentialError::RandomnessUnavailable => 503,
        }
    }
}

impl std::fmt::Display for CredentialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CredentialError::Unauthenticated => write!(f, "invalid credential"),
            CredentialError::Forbidden => write!(f, "insufficient scope"),
            CredentialError::RandomnessUnavailable => write!(f, "service unavailable"),
        }
    }
}

impl From<crate::random::CryptoError> for CredentialError {
    fn from(_: crate::random::CryptoError) -> Self {
        CredentialError::RandomnessUnavailable
    }
}

pub fn authorize(
    record: &NativeRestRecord,
    presented_secret: &str,
    required: Scope,
    now: u64,
    caller_user_id: &str,
    peppers: &[Pepper<'_>],
) -> Result<(), CredentialError> {
    use subtle::ConstantTimeEq as _;
    if caller_user_id.is_empty()
        || record.user_id != caller_user_id
        || record.revoked_at.is_some()
        || now < record.created_at
        || now > record.expires_at
        || record.expires_at > record.created_at.saturating_add(MAX_CREDENTIAL_TTL_SECS)
    {
        return Err(CredentialError::Unauthenticated);
    }
    let Some(pepper) = peppers.iter().find(|p| p.version == record.pepper_version) else {
        return Err(CredentialError::Unauthenticated);
    };
    let presented_hmac = credential_hmac(presented_secret, pepper.bytes);
    if presented_hmac
        .as_bytes()
        .ct_eq(record.key_hmac.as_bytes())
        .unwrap_u8()
        != 1
    {
        return Err(CredentialError::Unauthenticated);
    }
    if !record.scopes.contains(&required) {
        return Err(CredentialError::Forbidden);
    }
    Ok(())
}

pub fn revoke_credential(record: &mut NativeRestRecord, now: u64) {
    if record.revoked_at.is_none() {
        record.revoked_at = Some(now);
    }
}

pub fn revoke_all_for_user(records: &mut [NativeRestRecord], user_id: &str) -> usize {
    if user_id.is_empty() {
        return 0;
    }
    let mut revoked = 0;
    for record in records.iter_mut() {
        if record.user_id == user_id && record.revoked_at.is_none() {
            record.revoked_at = Some(record.created_at);
            revoked += 1;
        }
    }
    revoked
}

// The auth scheme is case-insensitive (RFC 7235 §2.1).
pub fn extract_bearer_key(authorization: Option<&str>) -> Result<&str, CredentialError> {
    let header = authorization.ok_or(CredentialError::Unauthenticated)?;
    let (scheme, token) = header
        .split_once(' ')
        .ok_or(CredentialError::Unauthenticated)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(CredentialError::Unauthenticated);
    }
    if token.is_empty() || token.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(CredentialError::Unauthenticated);
    }
    Ok(token)
}

pub fn is_plausible_credential_shape(token: &str) -> bool {
    let Some(rest) = token.strip_prefix(CREDENTIAL_PREFIX) else {
        return false;
    };
    if rest.len() != SECRET_ENTROPY_BASE62_LEN {
        return false;
    }
    rest.bytes().all(|b| {
        matches!(b,
        b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z')
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteDecision {
    Bearer(Scope),
    SessionOnly,
    Deny,
}

pub(crate) fn catalogue_page_id(path: &str) -> Option<&str> {
    ["/v1/artists/", "/v1/release-groups/"]
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix))
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

/// One song read, which may name the edition it was saved on.
pub(crate) fn track_page_id(path: &str) -> Option<&str> {
    path.strip_prefix("/v1/tracks/")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

pub(crate) fn like_track_target(path: &str) -> Option<&str> {
    path.strip_prefix("/v1/me/likes/track/")
        .filter(|target| !target.is_empty() && !target.contains('/'))
}

pub(crate) enum PlaylistRoute<'a> {
    Playlists,
    Import,
    PreviewExport,
    ImportExport,
    ImportKey,
    Playlist(&'a str),
    Duplicate(&'a str),
    Tracks(&'a str),
    Track(&'a str, &'a str),
    Order(&'a str),
    Cover(&'a str),
    Recommendations(&'a str),
    Folders,
    Folder(&'a str),
    Public(&'a str),
    Search,
    CoverImage(&'a str),
}

pub(crate) fn playlist_route(path: &str) -> Option<PlaylistRoute<'_>> {
    use PlaylistRoute::*;
    if cfg!(feature = "browser-playback-worker") {
        return None;
    }
    let handle = |id: &str| {
        id.len() == 22
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    let parts: Vec<&str> = path.strip_prefix("/v1/")?.split('/').collect();
    Some(match parts[..] {
        ["me", "playlists"] => Playlists,
        ["me", "playlists", "import"] => Import,
        ["me", "playlists", "import", "preview"] => PreviewExport,
        ["me", "playlists", "import", "confirm"] => ImportExport,
        ["me", "playlists", "import", "key"] => ImportKey,
        ["me", "playlists", id] if handle(id) => Playlist(id),
        ["me", "playlists", id, "duplicate"] if handle(id) => Duplicate(id),
        ["me", "playlists", id, "tracks"] if handle(id) => Tracks(id),
        ["me", "playlists", id, "tracks", "order"] if handle(id) => Order(id),
        ["me", "playlists", id, "tracks", mbid] if handle(id) => Track(id, mbid),
        ["me", "playlists", id, "cover"] if handle(id) => Cover(id),
        ["me", "playlists", id, "recommendations"] if handle(id) => Recommendations(id),
        ["me", "playlist-folders"] => Folders,
        ["me", "playlist-folders", id] if handle(id) => Folder(id),
        ["public-playlists", id] if handle(id) => Public(id),
        ["search", "playlists"] => Search,
        ["playlist-covers", id, n] if handle(id) && n.bytes().all(|b| b.is_ascii_digit()) => {
            CoverImage(id)
        }
        _ => return None,
    })
}

#[derive(Clone, Copy)]
pub(crate) enum BrowserSessionRoute<'a> {
    LikesImport,
    LikeTrack(&'a str),
    UnlikeTrack(&'a str),
    TasteList {
        bound: bool,
    },
    TastePut {
        bound: bool,
    },
    TasteClear {
        bound: bool,
    },
    PrivateSession,
    #[cfg(not(feature = "browser-playback-worker"))]
    DeviceSync,
    #[cfg(not(feature = "browser-playback-worker"))]
    DeviceCommand(&'a str),
    #[cfg(not(feature = "browser-playback-worker"))]
    DeviceHandoff(&'a str),
    #[cfg(not(feature = "browser-playback-worker"))]
    DeviceRemove(&'a str),
    PlayIssue,
    PlayHeartbeat,
    PlayEnd(&'a str),
}

#[cfg(not(feature = "browser-playback-worker"))]
pub(crate) const DEVICE_SYNC_PATH: &str = "/v1/me/devices/sync";

#[cfg(not(feature = "browser-playback-worker"))]
fn device_target<'a>(path: &'a str, rest: &str) -> Option<&'a str> {
    path.strip_prefix("/v1/me/devices/")?
        .strip_suffix(rest)
        .filter(|id| crate::member_devices::valid_device_id(id))
}

pub(crate) fn play_end_target(path: &str) -> Option<&str> {
    path.strip_prefix("/v1/plays/")?
        .strip_suffix("/end")
        .filter(|play_id| !play_id.is_empty() && !play_id.contains('/'))
}

pub(crate) fn browser_route<'a>(
    method: &str,
    path: &'a str,
    headless_playback: bool,
) -> Option<BrowserSessionRoute<'a>> {
    use crate::handlers::BOUND_TASTE_PATH;
    use BrowserSessionRoute::*;

    let bound = path == BOUND_TASTE_PATH;
    match (method, path) {
        ("POST", "/v1/me/likes/import") => Some(LikesImport),
        ("GET", "/v1/me/taste" | BOUND_TASTE_PATH) => Some(TasteList { bound }),
        ("PUT", "/v1/me/taste" | BOUND_TASTE_PATH) => Some(TastePut { bound }),
        ("DELETE", "/v1/me/taste" | BOUND_TASTE_PATH) => Some(TasteClear { bound }),
        ("PUT", "/v1/me/private-session") => Some(PrivateSession),
        #[cfg(not(feature = "browser-playback-worker"))]
        ("POST", DEVICE_SYNC_PATH) => Some(DeviceSync),
        ("POST", "/v1/plays") => Some(PlayIssue),
        ("POST", "/v1/plays/heartbeat") => Some(PlayHeartbeat),
        ("POST", path) => {
            let end = play_end_target(path)
                .filter(|_| headless_playback)
                .map(PlayEnd);
            #[cfg(not(feature = "browser-playback-worker"))]
            let end = device_target(path, "/commands").map(DeviceCommand).or(end);
            #[cfg(not(feature = "browser-playback-worker"))]
            let end = device_target(path, "/handoff").map(DeviceHandoff).or(end);
            end
        }
        ("PUT", path) => like_track_target(path).map(LikeTrack),
        ("DELETE", path) => {
            let unlike = like_track_target(path).map(UnlikeTrack);
            #[cfg(not(feature = "browser-playback-worker"))]
            let unlike = unlike.or_else(|| device_target(path, "").map(DeviceRemove));
            unlike
        }
        _ => None,
    }
}

pub(crate) const MEMBER_SETTINGS_PATH: &str = "/v1/me/settings";
pub(crate) const MEMBER_HIDDEN_PATH: &str = "/v1/me/hidden";
pub(crate) fn hidden_item_target(
    path: &str,
) -> Option<(crate::preference_rows::HiddenKind, String)> {
    use crate::preference_rows::HiddenKind;
    let rest = path.strip_prefix(MEMBER_HIDDEN_PATH)?.strip_prefix('/')?;
    let (kind, id) = match rest.split_once('/')? {
        ("tracks", id) => (HiddenKind::Track, id),
        ("artists", id) => (HiddenKind::Artist, id),
        _ => return None,
    };
    crate::meter_sink::is_uuid_shaped(id).then(|| (kind, id.to_ascii_lowercase()))
}
pub(crate) const MEMBER_LIBRARY_PATH: &str = "/v1/me/library";
pub(crate) const MEMBER_LIBRARY_IMPORT_PATH: &str = "/v1/me/library/import";

pub(crate) fn is_library_id(id: &str) -> bool {
    crate::catalogue::is_catalogue_mbid(id) && !id.bytes().any(|b| b.is_ascii_uppercase())
}

pub(crate) fn member_library_item(
    path: &str,
) -> Option<(crate::preference_rows::LibraryKind, &str, bool)> {
    let mut parts = path.strip_prefix("/v1/me/library/")?.split('/');
    let kind = crate::preference_rows::LibraryKind::parse(parts.next()?)?;
    let id = parts.next().filter(|id| is_library_id(id))?;
    let pin = match (parts.next(), parts.next()) {
        (None, _) => false,
        (Some("pin"), None) => true,
        _ => return None,
    };
    Some((kind, id, pin))
}
pub(crate) const DAYLIST_PATH: &str = "/v1/me/daylist";
pub(crate) const MEMBER_TASTE_EXCLUSIONS_PATH: &str = "/v1/me/taste-exclusions";
pub(crate) const MEMBER_EXPORT_PATH: &str = "/v1/me/export";
pub(crate) const MEMBER_MIXES_PATH: &str = "/v1/me/mixes";
pub(crate) const MEMBER_INVITES_PATH: &str = "/v1/me/invites";
pub(crate) const MEMBER_INVITE_HISTORY_PATH: &str = "/v1/me/invites/history";
pub(crate) const ADMIN_INVITE_BATCH_PATH: &str = "/v1/admin/invites/batch";
pub(crate) const ADMIN_INVITE_WINDOWS_PATH: &str = "/v1/admin/invite-windows";

pub(crate) fn admin_invite_tree_user(path: &str) -> Option<&str> {
    let id = path
        .strip_prefix("/v1/admin/users/")?
        .strip_suffix("/invite-tree")?;
    crate::ledger::is_valid_key_field(id, crate::ledger::MAX_USER_ID_LEN).then_some(id)
}

pub(crate) fn admin_invite_window_close_id(path: &str) -> Option<i64> {
    let id = path
        .strip_prefix(ADMIN_INVITE_WINDOWS_PATH)?
        .strip_prefix('/')?
        .strip_suffix("/close")?;
    if id.is_empty() || id.starts_with('0') || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
}

pub fn scope_for_operation(method: &str, path: &str) -> RouteDecision {
    scope_for_operation_with(method, path, false)
}

pub fn scope_for_operation_with(
    method: &str,
    path: &str,
    headless_playback: bool,
) -> RouteDecision {
    use RouteDecision::{Bearer, Deny, SessionOnly};
    if let Some(route) = browser_route(method, path, headless_playback) {
        return match route {
            BrowserSessionRoute::PlayIssue if !headless_playback => Bearer(Scope::PlaysWrite),
            BrowserSessionRoute::PlayHeartbeat if !headless_playback => Deny,
            BrowserSessionRoute::PlayIssue
            | BrowserSessionRoute::PlayHeartbeat
            | BrowserSessionRoute::PlayEnd(_) => Bearer(Scope::StreamRead),
            _ => SessionOnly,
        };
    }
    if matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE")
        && playlist_route(path).is_some()
    {
        return SessionOnly;
    }
    fn one_segment_after(prefix: &str, path: &str) -> bool {
        path.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'))
    }
    fn target_after(prefix: &str, path: &str) -> bool {
        path.strip_prefix(prefix)
            .is_some_and(crate::target_identity::valid_target_id)
    }
    fn hidden_item(path: &str) -> bool {
        hidden_item_target(path).is_some()
    }
    match method {
        "GET" => {
            if path == "/v1/library"
                || path == "/v1/artists"
                || path == "/v1/releases"
                || one_segment_after("/v1/releases/", path)
                || one_segment_after("/v1/artists/", path)
                || crate::catalogue_artist_extras::route(path).is_some()
                || one_segment_after("/v1/release-groups/", path)
                || path == "/v1/tracks"
                || one_segment_after("/v1/tracks/", path)
                || crate::catalogue_extras::Route::parse(path).is_some()
                || crate::lyrics::read_track_id(path).is_some()
                || path == "/v1/search"
                || path == "/v1/search/suggest"
                || path == "/v1/new-releases"
                || path == "/v1/search/lyrics"
                || path == "/v1/playlists"
                || target_after("/v1/playlists/", path)
            {
                return Bearer(Scope::LibraryRead);
            }
            if path == "/v1/stream" || target_after("/v1/stream/", path) {
                return Bearer(Scope::StreamRead);
            }
            if path == "/v1/me/track-requests" {
                return Bearer(Scope::RequestsWrite);
            }
            if matches!(
                path,
                "/v1/me"
                    | "/v1/indexers"
                    | "/v1/me/likes"
                    | "/v1/me/likes/session"
                    | "/v1/me/history"
                    | MEMBER_SETTINGS_PATH
                    | MEMBER_LIBRARY_PATH
                    | MEMBER_HIDDEN_PATH
                    | DAYLIST_PATH
                    | MEMBER_TASTE_EXCLUSIONS_PATH
                    | MEMBER_MIXES_PATH
                    | MEMBER_INVITES_PATH
                    | MEMBER_INVITE_HISTORY_PATH
            ) {
                return SessionOnly;
            }
            #[cfg(not(feature = "browser-playback-worker"))]
            if crate::catalogue_charts::Chart::from_path(path).is_some() {
                return SessionOnly;
            }
            if path == "/v1/plans" || path == "/v1/me/usage" || path == "/v1/me/subscription" {
                return SessionOnly;
            }
            if path == "/v1/credentials" {
                return SessionOnly;
            }
            if one_segment_after("/v1/operations/", path) {
                return SessionOnly;
            }
            if matches!(path, "/v1/admin/settings" | ADMIN_INVITE_WINDOWS_PATH)
                || admin_invite_tree_user(path).is_some()
            {
                return SessionOnly;
            }
            if path == "/v1/admin/ingest"
                || path.starts_with("/v1/admin/ingest?")
                || one_segment_after("/v1/admin/ingest/", path)
            {
                return SessionOnly;
            }
            if path == "/v1/admin/invites" {
                return SessionOnly;
            }
            if let Some(rest) = path.strip_prefix("/v1/admin/invites/") {
                if let Some((filter, value)) = rest.split_once('/') {
                    if matches!(filter, "status" | "issuer")
                        && !value.is_empty()
                        && !value.contains('/')
                    {
                        return SessionOnly;
                    }
                }
            }
            Deny
        }
        "HEAD" => {
            if path == "/v1/library"
                || path == "/v1/artists"
                || path == "/v1/releases"
                || path == "/v1/tracks"
                || path == "/v1/search"
                || path == "/v1/playlists"
            {
                return Bearer(Scope::LibraryRead);
            }
            Deny
        }
        "POST" => {
            if path == "/v1/playlists" {
                return Bearer(Scope::PlaylistsWrite);
            }
            if matches!(path, "/v1/ingest" | "/v1/ingest/jobs") {
                return Bearer(Scope::IngestSubmit);
            }
            if matches!(path, "/v1/track-requests" | "/v1/live-requests") {
                return Bearer(Scope::RequestsWrite);
            }
            if path == "/v1/indexers"
                || path == "/v1/credentials"
                || path == "/v1/auth/passkey/login/start"
                || path == "/v1/session/refresh"
                || path == "/v1/session/dbsc/start"
                || path == "/v1/session/dbsc/refresh"
                || path == "/v1/session/revoke-all"
                || path == "/v1/billing/checkout"
                || path == "/v1/billing/portal"
                || path == "/v1/admin/ingest"
                || path == MEMBER_INVITES_PATH
                || path == MEMBER_LIBRARY_IMPORT_PATH
                || path == MEMBER_EXPORT_PATH
            {
                return SessionOnly;
            }
            if let Some(rest) = path.strip_prefix("/v1/libraries/") {
                if let Some((id, tail)) = rest.split_once('/') {
                    if !id.is_empty() && tail == "members" {
                        return SessionOnly;
                    }
                }
            }
            if path == ADMIN_INVITE_WINDOWS_PATH || admin_invite_window_close_id(path).is_some() {
                return SessionOnly;
            }
            if matches!(path, "/v1/admin/invites" | ADMIN_INVITE_BATCH_PATH) {
                return SessionOnly;
            }
            if let Some(rest) = path.strip_prefix("/v1/admin/invites/") {
                if let Some((id, tail)) = rest.split_once('/') {
                    if !id.is_empty() && tail == "revoke" {
                        return SessionOnly;
                    }
                }
            }
            Deny
        }
        "PUT" => {
            if target_after("/v1/playlists/", path) {
                return Bearer(Scope::PlaylistsWrite);
            }
            if matches!(
                path,
                "/v1/me" | MEMBER_SETTINGS_PATH | MEMBER_TASTE_EXCLUSIONS_PATH
            ) || member_library_item(path).is_some()
                || hidden_item(path)
            {
                return SessionOnly;
            }
            if one_segment_after("/v1/admin/settings/", path)
                || crate::lyrics::admin_track_id(path).is_some()
            {
                return SessionOnly;
            }
            if let Some(rest) = path.strip_prefix("/v1/admin/users/") {
                if let Some((id, tail)) = rest.split_once('/') {
                    if !id.is_empty() && tail == "role" {
                        return SessionOnly;
                    }
                }
            }
            Deny
        }
        "PATCH" => {
            if target_after("/v1/playlists/", path) {
                return Bearer(Scope::PlaylistsWrite);
            }
            Deny
        }
        "DELETE" => {
            if target_after("/v1/playlists/", path) {
                return Bearer(Scope::PlaylistsWrite);
            }
            if one_segment_after("/v1/libraries/", path) {
                return SessionOnly;
            }
            if matches!(path, "/v1/account" | MEMBER_TASTE_EXCLUSIONS_PATH)
                || member_library_item(path).is_some_and(|(_, _, pin)| !pin)
                || hidden_item(path)
            {
                return SessionOnly;
            }
            if target_after("/v1/credentials/", path) {
                return SessionOnly;
            }
            Deny
        }
        _ => Deny,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEPPER_BYTES: &[u8] = b"synthetic-unit-pepper-32-bytes!!!!!";

    fn pepper() -> Pepper<'static> {
        Pepper {
            version: 1,
            bytes: PEPPER_BYTES,
        }
    }

    const USER: &str = "user-unit";
    const NOW: u64 = 1_700_000_000;

    #[test]
    fn issued_wrapper_debug_names_record_without_secret() {
        let cred =
            issue_credential(USER, &[Scope::LibraryRead], 60, NOW, &pepper()).expect("issue");
        let debug = format!("{:?}", cred);
        assert!(debug.contains(&cred.record.id));
        assert!(!debug.contains(&cred.display_once));
        assert!(!debug.contains(&cred.record.key_hmac));
    }

    #[test]
    fn plausible_shape_gate_accepts_only_minted_form() {
        let minted =
            issue_credential(USER, &[Scope::LibraryRead], 60, NOW, &pepper()).expect("issue");
        assert!(
            is_plausible_credential_shape(&minted.display_once),
            "a freshly minted secret must pass the shape gate"
        );
        for bad in ["", "bearer abc", "Bearer ntk_abc", "atk_"] {
            assert!(
                !is_plausible_credential_shape(bad),
                "{bad:?} must fail the shape gate"
            );
        }
        let good_tail = &minted.display_once[CREDENTIAL_PREFIX.len()..];
        assert_eq!(good_tail.len(), SECRET_ENTROPY_BASE62_LEN);
        assert!(!is_plausible_credential_shape(&format!(
            "{CREDENTIAL_PREFIX}{}",
            &good_tail[..SECRET_ENTROPY_BASE62_LEN - 1]
        )));
        assert!(!is_plausible_credential_shape(&format!(
            "{CREDENTIAL_PREFIX}{}0",
            good_tail
        )));
        let mut dashed = good_tail.to_string();
        dashed.replace_range(0..1, "-");
        assert!(!is_plausible_credential_shape(&format!(
            "{CREDENTIAL_PREFIX}{dashed}"
        )));
        assert!(is_plausible_credential_shape(&format!(
            "{CREDENTIAL_PREFIX}{}",
            "0".repeat(SECRET_ENTROPY_BASE62_LEN)
        )));
    }

    #[test]
    fn head_revalidates_every_catalog_root_and_nothing_else() {
        for path in [
            "/v1/library",
            "/v1/artists",
            "/v1/releases",
            "/v1/tracks",
            "/v1/search",
            "/v1/playlists",
        ] {
            assert_eq!(
                scope_for_operation("HEAD", path),
                RouteDecision::Bearer(Scope::LibraryRead),
                "HEAD {path}"
            );
        }
        for path in [
            "/api/library",
            "/v1/plays",
            "/v1/stream",
            "/v1/ingest",
            "/v1/nope",
        ] {
            assert_eq!(
                scope_for_operation("HEAD", path),
                RouteDecision::Deny,
                "HEAD {path}"
            );
        }
    }
}
