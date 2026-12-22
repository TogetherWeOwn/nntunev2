use serde::{Deserialize, Serialize};

pub const MAX_NAME_LEN: usize = 120;
pub const MAX_ITEMS: usize = 500;
pub const MAX_ITEM_LEN: usize = 128;
pub const MAX_PAGE_SIZE: usize = 50;

pub fn clamp_page_size(requested: usize) -> usize {
    requested.clamp(1, MAX_PAGE_SIZE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryError {
    Unauthorized,
    Forbidden,
    NotFound,
    AccountDeleting,
    Invalid,
    RandomnessUnavailable,
}

impl LibraryError {
    pub fn http_status(&self) -> u16 {
        match self {
            LibraryError::Unauthorized => 401,
            LibraryError::Forbidden => 403,
            LibraryError::NotFound => 404,
            LibraryError::AccountDeleting => 409,
            LibraryError::Invalid => 422,
            LibraryError::RandomnessUnavailable => 503,
        }
    }
}

impl std::fmt::Display for LibraryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LibraryError::Unauthorized => write!(f, "authentication required"),
            LibraryError::Forbidden => write!(f, "not the owner"),
            LibraryError::NotFound => write!(f, "not found"),
            LibraryError::AccountDeleting => write!(f, "account is being deleted"),
            LibraryError::Invalid => write!(f, "invalid genre or playlist"),
            LibraryError::RandomnessUnavailable => write!(f, "service unavailable"),
        }
    }
}

impl From<crate::random::CryptoError> for LibraryError {
    fn from(_: crate::random::CryptoError) -> Self {
        LibraryError::RandomnessUnavailable
    }
}

pub fn fenced_write_outcome(
    affected_rows: u64,
    account_deleting: Option<bool>,
) -> Result<(), LibraryError> {
    use crate::account_deletion::{classify_fenced_write, FencedWriteOutcome};
    match classify_fenced_write(affected_rows, account_deleting) {
        FencedWriteOutcome::Written => Ok(()),
        FencedWriteOutcome::AccountDeleting => Err(LibraryError::AccountDeleting),
        FencedWriteOutcome::NoRow => Err(LibraryError::NotFound),
    }
}

pub fn new_public_id() -> Result<String, LibraryError> {
    let bytes = crate::random::secure_random_bytes::<16>()?;
    Ok(crate::b64::encode(&bytes))
}

fn require_caller(caller: Option<&str>) -> Result<&str, LibraryError> {
    match caller {
        Some(user) if !user.is_empty() => Ok(user),
        _ => Err(LibraryError::Unauthorized),
    }
}

pub(crate) fn check_name(name: &str) -> Result<String, LibraryError> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.chars().count() > MAX_NAME_LEN {
        return Err(LibraryError::Invalid);
    }
    Ok(trimmed.to_string())
}

fn check_items(items: Vec<String>) -> Result<Vec<String>, LibraryError> {
    if items.len() > MAX_ITEMS {
        return Err(LibraryError::Invalid);
    }
    items
        .into_iter()
        .map(|item| {
            let trimmed = item.trim();
            if trimmed.is_empty()
                || trimmed.contains('\0')
                || trimmed.chars().count() > MAX_ITEM_LEN
            {
                return Err(LibraryError::Invalid);
            }
            Ok(trimmed.to_string())
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct GenreRow {
    pub internal_id: i64,
    pub public_id: String,
    pub owner_user_id: String,
    pub name: String,
    pub is_public: bool,
}

#[derive(Debug, Clone)]
pub struct PlaylistRow {
    pub internal_id: i64,
    pub public_id: String,
    pub owner_user_id: String,
    pub name: String,
    pub items: Vec<String>,
    pub is_public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenreResponse {
    pub id: String,
    pub name: String,
    pub is_public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistResponse {
    pub id: String,
    pub name: String,
    pub items: Vec<String>,
    pub is_public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: String,
    pub name: String,
    pub is_public: bool,
}

fn genre_response(row: &GenreRow) -> GenreResponse {
    GenreResponse {
        id: row.public_id.clone(),
        name: row.name.clone(),
        is_public: row.is_public,
    }
}

fn playlist_response(row: &PlaylistRow) -> PlaylistResponse {
    PlaylistResponse {
        id: row.public_id.clone(),
        name: row.name.clone(),
        items: row.items.clone(),
        is_public: row.is_public,
    }
}

fn playlist_summary(row: &PlaylistRow) -> PlaylistSummary {
    PlaylistSummary {
        id: row.public_id.clone(),
        name: row.name.clone(),
        is_public: row.is_public,
    }
}

pub const MAX_CURSOR_PUBLIC_ID_LEN: usize = 128;
const MAX_CURSOR_LEN: usize = 192;

pub fn page_cursor(last_public_id: &str) -> String {
    crate::b64::encode(last_public_id.as_bytes())
}

pub fn parse_page_cursor(cursor: &str) -> Result<String, LibraryError> {
    if cursor.is_empty() || cursor.len() > MAX_CURSOR_LEN {
        return Err(LibraryError::Invalid);
    }
    let bytes = crate::b64::decode(cursor).map_err(|_| LibraryError::Invalid)?;
    let id = std::str::from_utf8(&bytes).map_err(|_| LibraryError::Invalid)?;
    if !crate::ledger::is_valid_key_field(id, MAX_CURSOR_PUBLIC_ID_LEN) {
        return Err(LibraryError::Invalid);
    }
    Ok(id.to_string())
}

fn genre_visible(caller: &str, row: &GenreRow) -> bool {
    row.is_public || row.owner_user_id == caller
}

fn playlist_visible(caller: &str, row: &PlaylistRow) -> bool {
    row.is_public || row.owner_user_id == caller
}

pub fn list_genres(
    caller: Option<&str>,
    rows: &[GenreRow],
) -> Result<Vec<GenreResponse>, LibraryError> {
    let caller = require_caller(caller)?;
    Ok(rows
        .iter()
        .filter(|row| genre_visible(caller, row))
        .map(genre_response)
        .collect())
}

pub fn list_playlists(
    caller: Option<&str>,
    rows: &[PlaylistRow],
) -> Result<Vec<PlaylistSummary>, LibraryError> {
    let caller = require_caller(caller)?;
    Ok(rows
        .iter()
        .filter(|row| playlist_visible(caller, row))
        .map(playlist_summary)
        .collect())
}

pub fn list_genres_page(
    caller: Option<&str>,
    rows: &[GenreRow],
    limit: usize,
    after: Option<&str>,
) -> Result<Vec<GenreResponse>, LibraryError> {
    let caller = require_caller(caller)?;
    let limit = clamp_page_size(limit);
    let mut visible: Vec<&GenreRow> = rows
        .iter()
        .filter(|row| genre_visible(caller, row))
        .collect();
    visible.sort_by(|a, b| b.public_id.cmp(&a.public_id));
    if let Some(cursor) = after {
        let cursor_id = parse_page_cursor(cursor)?;
        visible.retain(|row| row.public_id < cursor_id);
    }
    visible.truncate(limit);
    Ok(visible.iter().map(|row| genre_response(row)).collect())
}

pub fn list_playlists_page(
    caller: Option<&str>,
    rows: &[PlaylistRow],
    limit: usize,
    after: Option<&str>,
) -> Result<Vec<PlaylistSummary>, LibraryError> {
    let caller = require_caller(caller)?;
    let limit = clamp_page_size(limit);
    let mut visible: Vec<&PlaylistRow> = rows
        .iter()
        .filter(|row| playlist_visible(caller, row))
        .collect();
    visible.sort_by(|a, b| b.public_id.cmp(&a.public_id));
    if let Some(cursor) = after {
        let cursor_id = parse_page_cursor(cursor)?;
        visible.retain(|row| row.public_id < cursor_id);
    }
    visible.truncate(limit);
    Ok(visible.iter().map(|row| playlist_summary(row)).collect())
}

pub fn get_genre(
    caller: Option<&str>,
    rows: &[GenreRow],
    public_id: &str,
) -> Result<GenreResponse, LibraryError> {
    let caller = require_caller(caller)?;
    rows.iter()
        .filter(|row| genre_visible(caller, row))
        .find(|row| row.public_id == public_id)
        .map(genre_response)
        .ok_or(LibraryError::NotFound)
}

pub fn get_playlist(
    caller: Option<&str>,
    rows: &[PlaylistRow],
    public_id: &str,
) -> Result<PlaylistResponse, LibraryError> {
    let caller = require_caller(caller)?;
    rows.iter()
        .filter(|row| playlist_visible(caller, row))
        .find(|row| row.public_id == public_id)
        .map(playlist_response)
        .ok_or(LibraryError::NotFound)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewGenre {
    pub public_id: String,
    pub owner_user_id: String,
    pub name: String,
    pub is_public: bool,
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewPlaylist {
    pub public_id: String,
    pub owner_user_id: String,
    pub name: String,
    pub items: Vec<String>,
    pub is_public: bool,
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreUpdate {
    pub public_id: String,
    pub owner_user_id: String,
    pub name: String,
    pub is_public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistUpdate {
    pub public_id: String,
    pub owner_user_id: String,
    pub name: String,
    pub items: Vec<String>,
    pub is_public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenreDelete {
    pub public_id: String,
    pub owner_user_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistDelete {
    pub public_id: String,
    pub owner_user_id: String,
}

pub fn prepare_genre_insert(
    caller: Option<&str>,
    name: &str,
    is_public: bool,
    now: u64,
) -> Result<NewGenre, LibraryError> {
    let caller = require_caller(caller)?;
    let name = check_name(name)?;
    Ok(NewGenre {
        public_id: new_public_id()?,
        owner_user_id: caller.to_string(),
        name,
        is_public,
        created_at: now,
    })
}

pub fn prepare_playlist_insert(
    caller: Option<&str>,
    name: &str,
    items: Vec<String>,
    is_public: bool,
    now: u64,
) -> Result<NewPlaylist, LibraryError> {
    let caller = require_caller(caller)?;
    let name = check_name(name)?;
    let items = check_items(items)?;
    Ok(NewPlaylist {
        public_id: new_public_id()?,
        owner_user_id: caller.to_string(),
        name,
        items,
        is_public,
        created_at: now,
    })
}

fn find_visible_genre<'a>(
    caller: &str,
    rows: &'a [GenreRow],
    public_id: &str,
) -> Result<&'a GenreRow, LibraryError> {
    rows.iter()
        .filter(|row| genre_visible(caller, row))
        .find(|row| row.public_id == public_id)
        .ok_or(LibraryError::NotFound)
}

fn find_visible_playlist<'a>(
    caller: &str,
    rows: &'a [PlaylistRow],
    public_id: &str,
) -> Result<&'a PlaylistRow, LibraryError> {
    rows.iter()
        .filter(|row| playlist_visible(caller, row))
        .find(|row| row.public_id == public_id)
        .ok_or(LibraryError::NotFound)
}

fn require_genre_owner(caller: &str, row: &GenreRow) -> Result<(), LibraryError> {
    if row.owner_user_id == caller {
        Ok(())
    } else {
        Err(LibraryError::Forbidden)
    }
}

fn require_playlist_owner(caller: &str, row: &PlaylistRow) -> Result<(), LibraryError> {
    if row.owner_user_id == caller {
        Ok(())
    } else {
        Err(LibraryError::Forbidden)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationLookup {
    pub public_id: String,
    pub is_owner: bool,
}

fn require_lookup_owner(lookup: Option<MutationLookup>) -> Result<String, LibraryError> {
    let lookup = lookup.ok_or(LibraryError::NotFound)?;
    if lookup.is_owner {
        Ok(lookup.public_id)
    } else {
        Err(LibraryError::Forbidden)
    }
}

pub fn authorize_genre_update_from_lookup(
    caller: Option<&str>,
    lookup: Option<MutationLookup>,
    name: &str,
    is_public: bool,
) -> Result<GenreUpdate, LibraryError> {
    let caller = require_caller(caller)?;
    let public_id = require_lookup_owner(lookup)?;
    Ok(GenreUpdate {
        public_id,
        owner_user_id: caller.to_string(),
        name: check_name(name)?,
        is_public,
    })
}

pub fn authorize_genre_delete_from_lookup(
    caller: Option<&str>,
    lookup: Option<MutationLookup>,
) -> Result<GenreDelete, LibraryError> {
    let caller = require_caller(caller)?;
    let public_id = require_lookup_owner(lookup)?;
    Ok(GenreDelete {
        public_id,
        owner_user_id: caller.to_string(),
    })
}

pub fn authorize_playlist_update_from_lookup(
    caller: Option<&str>,
    lookup: Option<MutationLookup>,
    name: &str,
    items: Vec<String>,
    is_public: bool,
) -> Result<PlaylistUpdate, LibraryError> {
    let caller = require_caller(caller)?;
    let public_id = require_lookup_owner(lookup)?;
    Ok(PlaylistUpdate {
        public_id,
        owner_user_id: caller.to_string(),
        name: check_name(name)?,
        items: check_items(items)?,
        is_public,
    })
}

pub fn authorize_playlist_delete_from_lookup(
    caller: Option<&str>,
    lookup: Option<MutationLookup>,
) -> Result<PlaylistDelete, LibraryError> {
    let caller = require_caller(caller)?;
    let public_id = require_lookup_owner(lookup)?;
    Ok(PlaylistDelete {
        public_id,
        owner_user_id: caller.to_string(),
    })
}

pub fn authorize_genre_update(
    caller: Option<&str>,
    rows: &[GenreRow],
    public_id: &str,
    name: &str,
    is_public: bool,
) -> Result<GenreUpdate, LibraryError> {
    let caller = require_caller(caller)?;
    let row = find_visible_genre(caller, rows, public_id)?;
    require_genre_owner(caller, row)?;
    Ok(GenreUpdate {
        public_id: row.public_id.clone(),
        owner_user_id: caller.to_string(),
        name: check_name(name)?,
        is_public,
    })
}

pub fn authorize_genre_delete(
    caller: Option<&str>,
    rows: &[GenreRow],
    public_id: &str,
) -> Result<GenreDelete, LibraryError> {
    let caller = require_caller(caller)?;
    let row = find_visible_genre(caller, rows, public_id)?;
    require_genre_owner(caller, row)?;
    Ok(GenreDelete {
        public_id: row.public_id.clone(),
        owner_user_id: caller.to_string(),
    })
}

pub fn authorize_playlist_update(
    caller: Option<&str>,
    rows: &[PlaylistRow],
    public_id: &str,
    name: &str,
    items: Vec<String>,
    is_public: bool,
) -> Result<PlaylistUpdate, LibraryError> {
    let caller = require_caller(caller)?;
    let row = find_visible_playlist(caller, rows, public_id)?;
    require_playlist_owner(caller, row)?;
    Ok(PlaylistUpdate {
        public_id: row.public_id.clone(),
        owner_user_id: caller.to_string(),
        name: check_name(name)?,
        items: check_items(items)?,
        is_public,
    })
}

pub fn authorize_playlist_delete(
    caller: Option<&str>,
    rows: &[PlaylistRow],
    public_id: &str,
) -> Result<PlaylistDelete, LibraryError> {
    let caller = require_caller(caller)?;
    let row = find_visible_playlist(caller, rows, public_id)?;
    require_playlist_owner(caller, row)?;
    Ok(PlaylistDelete {
        public_id: row.public_id.clone(),
        owner_user_id: caller.to_string(),
    })
}

pub fn genre_list_statement() -> &'static str {
    "SELECT public_id, name, is_public FROM genres WHERE (owner_user_id = $1 OR is_public = TRUE) AND ($3::TEXT IS NULL OR public_id COLLATE \"C\" < $3::TEXT COLLATE \"C\") ORDER BY public_id COLLATE \"C\" DESC LIMIT $2"
}

pub fn genre_read_statement() -> &'static str {
    "SELECT public_id, name, is_public FROM genres WHERE public_id = $1 AND (owner_user_id = $2 OR is_public = TRUE)"
}

pub fn genre_mutation_lookup_statement() -> &'static str {
    "SELECT public_id, (owner_user_id = $2) AS is_owner FROM genres WHERE public_id = $1 AND (owner_user_id = $2 OR is_public = TRUE)"
}

pub fn genre_insert_statement() -> &'static str {
    "INSERT INTO genres (public_id, owner_user_id, name, is_public, created_at) SELECT $1, $2, $3, $4, $5 FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence"
}

pub fn genre_update_statement() -> &'static str {
    "UPDATE genres SET name = $3, is_public = $4 FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE genres.public_id = $1 AND genres.owner_user_id = $2"
}

pub fn genre_delete_statement() -> &'static str {
    "DELETE FROM genres USING (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE genres.public_id = $1 AND genres.owner_user_id = $2"
}

pub fn playlist_list_statement() -> &'static str {
    "SELECT public_id, name, is_public FROM playlists WHERE (owner_user_id = $1 OR is_public = TRUE) AND ($3::TEXT IS NULL OR public_id COLLATE \"C\" < $3::TEXT COLLATE \"C\") ORDER BY public_id COLLATE \"C\" DESC LIMIT $2"
}

pub fn playlist_read_statement() -> &'static str {
    "SELECT public_id, name, items, is_public FROM playlists WHERE public_id = $1 AND (owner_user_id = $2 OR is_public = TRUE)"
}

pub fn playlist_mutation_lookup_statement() -> &'static str {
    "SELECT public_id, (owner_user_id = $2) AS is_owner FROM playlists WHERE public_id = $1 AND (owner_user_id = $2 OR is_public = TRUE)"
}

pub fn playlist_insert_statement() -> &'static str {
    "INSERT INTO playlists (public_id, owner_user_id, name, items, is_public, created_at) SELECT $1, $2, $3, $4, $5, $6 FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence"
}

pub fn playlist_update_statement() -> &'static str {
    "UPDATE playlists SET name = $3, items = $4, is_public = $5 FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE playlists.public_id = $1 AND playlists.owner_user_id = $2"
}

pub fn playlist_delete_statement() -> &'static str {
    "DELETE FROM playlists USING (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence WHERE playlists.public_id = $1 AND playlists.owner_user_id = $2"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn randomness_unavailable_is_503_service_unavailable() {
        let err = LibraryError::RandomnessUnavailable;
        assert_eq!(err.http_status(), 503);
        assert_eq!(err.to_string(), "service unavailable");
        let api = crate::api_error::ApiError::from(err);
        assert_eq!(
            (api.code, api.status, api.retryable),
            ("service_unavailable", 503, true)
        );
        assert_eq!(api.message, "service unavailable");
        assert_eq!(
            LibraryError::from(crate::random::CryptoError::RandomnessUnavailable),
            LibraryError::RandomnessUnavailable
        );
    }

    #[test]
    fn page_size_is_clamped() {
        assert_eq!(clamp_page_size(0), 1);
        assert_eq!(clamp_page_size(10), 10);
        assert_eq!(clamp_page_size(MAX_PAGE_SIZE), MAX_PAGE_SIZE);
        assert_eq!(clamp_page_size(MAX_PAGE_SIZE + 1), MAX_PAGE_SIZE);
        assert_eq!(clamp_page_size(usize::MAX), MAX_PAGE_SIZE);
    }

    #[test]
    fn page_cursor_round_trips_public_ids_only() {
        for id in ["g-public-opaque-01", "p-public-0001", &"x".repeat(128)] {
            assert_eq!(parse_page_cursor(&page_cursor(id)), Ok(id.to_string()));
        }
        assert_eq!(
            parse_page_cursor(&page_cursor("g-public-opaque-01")),
            Ok("g-public-opaque-01".to_string())
        );
        assert_eq!(crate::b64::decode("Zg").unwrap(), b"f");
        assert!(crate::b64::decode("Zh").is_err());
        assert_eq!(parse_page_cursor("Zg"), Ok("f".to_string()));
        assert_eq!(parse_page_cursor("Zh"), Err(LibraryError::Invalid));
        assert_eq!(parse_page_cursor(""), Err(LibraryError::Invalid));
        assert_eq!(parse_page_cursor("!!!"), Err(LibraryError::Invalid));
        assert_eq!(
            parse_page_cursor(&"A".repeat(193)),
            Err(LibraryError::Invalid)
        );
        assert_eq!(LibraryError::Invalid.http_status(), 422);
    }

    fn many_playlist_rows(n: usize) -> Vec<PlaylistRow> {
        (0..n)
            .map(|i| PlaylistRow {
                internal_id: i as i64 + 1,
                public_id: format!("p-public-{:04}", n - 1 - i),
                owner_user_id: "user-bob".into(),
                name: format!("Public {i:04}"),
                items: vec!["track-opaque".into()],
                is_public: true,
            })
            .collect()
    }

    #[test]
    fn pages_are_bounded_by_public_id_and_chainable() {
        let rows = many_playlist_rows(MAX_PAGE_SIZE + 10);
        let first = list_playlists_page(Some("user-alice"), &rows, 5000, None).unwrap();
        assert_eq!(first.len(), MAX_PAGE_SIZE);
        assert_eq!(first[0].id, format!("p-public-{:04}", MAX_PAGE_SIZE + 9));
        assert_eq!(first[0].name, "Public 0000");
        let json = serde_json::to_string(&first[0]).unwrap();
        assert!(!json.contains("items"), "list shapes omit items: {json}");

        let last_first_page = first[MAX_PAGE_SIZE - 1].id.clone();
        let second = list_playlists_page(
            Some("user-alice"),
            &rows,
            MAX_PAGE_SIZE,
            Some(&page_cursor(&last_first_page)),
        )
        .unwrap();
        assert_eq!(second.len(), 10);
        assert!(second.iter().all(|p| p.id != last_first_page));

        assert_eq!(
            list_playlists_page(None, &rows, 10, None),
            Err(LibraryError::Unauthorized)
        );
        assert_eq!(
            list_playlists_page(Some("user-alice"), &rows, 10, Some("!!!")),
            Err(LibraryError::Invalid)
        );
        let replay = list_playlists_page(
            Some("user-alice"),
            &rows,
            MAX_PAGE_SIZE,
            Some(&page_cursor("p-public-9999")),
        )
        .unwrap();
        assert_eq!(replay, first);
    }

    #[test]
    fn paging_continues_when_cursor_row_is_deleted_or_hidden() {
        let rows = many_playlist_rows(60);
        let first = list_playlists_page(Some("user-alice"), &rows, 10, None).unwrap();
        let cursor_id = first.last().unwrap().id.clone();
        let after = page_cursor(&cursor_id);
        let expected: Vec<String> = (40..50).rev().map(|i| format!("p-public-{i:04}")).collect();

        let mut deleted = rows.clone();
        deleted.retain(|row| row.public_id != cursor_id);
        let after_delete =
            list_playlists_page(Some("user-alice"), &deleted, 10, Some(&after)).unwrap();
        assert_eq!(
            after_delete
                .iter()
                .map(|row| row.id.clone())
                .collect::<Vec<_>>(),
            expected
        );

        let mut hidden = rows;
        let boundary = hidden
            .iter_mut()
            .find(|row| row.public_id == cursor_id)
            .unwrap();
        boundary.is_public = false;
        boundary.owner_user_id = "user-bob".into();
        let after_hide =
            list_playlists_page(Some("user-alice"), &hidden, 10, Some(&after)).unwrap();
        assert_eq!(
            after_hide
                .iter()
                .map(|row| row.id.clone())
                .collect::<Vec<_>>(),
            expected
        );

        let first_ids: Vec<String> = first.iter().map(|row| row.id.clone()).collect();
        let mut page_gone = many_playlist_rows(60);
        page_gone.retain(|row| !first_ids.contains(&row.public_id));
        let after_whole_delete =
            list_playlists_page(Some("user-alice"), &page_gone, 10, Some(&after)).unwrap();
        assert_eq!(
            after_whole_delete
                .iter()
                .map(|row| row.id.clone())
                .collect::<Vec<_>>(),
            expected
        );

        let mut page_hidden = many_playlist_rows(60);
        for row in page_hidden
            .iter_mut()
            .filter(|row| first_ids.contains(&row.public_id))
        {
            row.is_public = false;
            row.owner_user_id = "user-bob".into();
        }
        let after_whole_hide =
            list_playlists_page(Some("user-alice"), &page_hidden, 10, Some(&after)).unwrap();
        assert_eq!(
            after_whole_hide
                .iter()
                .map(|row| row.id.clone())
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn own_older_row_is_reachable_by_following_the_cursor() {
        let mut rows: Vec<PlaylistRow> = vec![PlaylistRow {
            internal_id: 1,
            public_id: "p-alice-own".into(),
            owner_user_id: "user-alice".into(),
            name: "Alice Own".into(),
            items: vec![],
            is_public: false,
        }];
        rows.extend((0..120).map(|i| PlaylistRow {
            internal_id: i as i64 + 2,
            public_id: format!("p-bob-{i:04}"),
            owner_user_id: "user-bob".into(),
            name: format!("Bob {i:04}"),
            items: vec![],
            is_public: true,
        }));
        let mut after: Option<String> = None;
        let mut seen_own = false;
        let mut pages = 0;
        loop {
            let page =
                list_playlists_page(Some("user-alice"), &rows, MAX_PAGE_SIZE, after.as_deref())
                    .unwrap();
            pages += 1;
            assert!(pages < 10, "paging must terminate");
            if page.iter().any(|p| p.id == "p-alice-own") {
                seen_own = true;
            }
            if page.len() < MAX_PAGE_SIZE {
                break;
            }
            after = Some(page_cursor(&page.last().unwrap().id));
        }
        assert!(seen_own, "caller's own older row reachable via cursor");
        assert_eq!(pages, 3, "121 rows at 50/page");
    }

    #[test]
    fn genre_pages_are_bounded() {
        let n = MAX_PAGE_SIZE + 5;
        let rows: Vec<GenreRow> = (0..n)
            .map(|i| GenreRow {
                internal_id: i as i64 + 1,
                public_id: format!("g-public-{:04}", n - 1 - i),
                owner_user_id: "user-bob".into(),
                name: format!("Genre {i:04}"),
                is_public: true,
            })
            .collect();
        let page = list_genres_page(Some("user-alice"), &rows, usize::MAX, None).unwrap();
        assert_eq!(page.len(), MAX_PAGE_SIZE);
        assert_eq!(page[0].id, format!("g-public-{:04}", n - 1));
        assert_eq!(page[0].name, "Genre 0000");
    }

    #[test]
    fn lookup_authorizers_drive_403_404_from_statement_output() {
        let own = Some(MutationLookup {
            public_id: "g-alice-public-opaque-02".into(),
            is_owner: true,
        });
        let update =
            authorize_genre_update_from_lookup(Some("user-alice"), own, "Renamed", true).unwrap();
        assert_eq!(update.owner_user_id, "user-alice");
        assert_eq!(update.public_id, "g-alice-public-opaque-02");

        let foreign = Some(MutationLookup {
            public_id: "g-bob-public-opaque-04".into(),
            is_owner: false,
        });
        assert_eq!(
            authorize_genre_update_from_lookup(Some("user-alice"), foreign.clone(), "X", true),
            Err(LibraryError::Forbidden)
        );
        assert_eq!(
            authorize_genre_delete_from_lookup(Some("user-alice"), foreign),
            Err(LibraryError::Forbidden)
        );
        assert_eq!(
            authorize_genre_delete_from_lookup(Some("user-alice"), None),
            Err(LibraryError::NotFound)
        );
        assert_eq!(
            authorize_playlist_delete_from_lookup(Some("user-alice"), None),
            Err(LibraryError::NotFound)
        );
        assert_eq!(
            authorize_genre_update_from_lookup(
                None,
                Some(MutationLookup {
                    public_id: "g-alice-public-opaque-02".into(),
                    is_owner: true,
                }),
                "Renamed",
                true
            ),
            Err(LibraryError::Unauthorized)
        );
        let playlist_update = authorize_playlist_update_from_lookup(
            Some("user-alice"),
            Some(MutationLookup {
                public_id: "p-alice-public-opaque-12".into(),
                is_owner: true,
            }),
            "Party",
            vec!["track-opaque".into()],
            true,
        )
        .unwrap();
        assert_eq!(playlist_update.owner_user_id, "user-alice");
    }

    #[test]
    fn list_and_lookup_statements_are_bounded_and_owner_free() {
        for sql in [genre_list_statement(), playlist_list_statement()] {
            assert!(
                sql.contains("ORDER BY public_id COLLATE \"C\" DESC"),
                "{sql}"
            );
            assert!(sql.contains("LIMIT $2"), "{sql}");
            assert!(
                sql.contains(
                    "AND ($3::TEXT IS NULL OR public_id COLLATE \"C\" < $3::TEXT COLLATE \"C\") ORDER BY"
                ),
                "{sql}"
            );
            assert_eq!(
                sql.matches("(owner_user_id = $1 OR is_public = TRUE)")
                    .count(),
                1,
                "{sql}"
            );
            assert!(!sql.contains("SELECT id FROM"), "{sql}");
        }
        for sql in [genre_list_statement(), playlist_list_statement()] {
            let select = sql.split(" FROM ").next().unwrap();
            assert!(select.contains("public_id"), "{select}");
            assert!(!select.contains("items"), "{select}");
            assert!(!select.contains("owner"), "{select}");
            assert!(!select.contains("internal"), "{select}");
        }
        let playlist_select = playlist_list_statement().split(" FROM ").next().unwrap();
        assert!(!playlist_select.contains("items"), "{playlist_select}");
        assert!(!playlist_select.contains("owner"), "{playlist_select}");
        assert!(!playlist_select.contains("internal"), "{playlist_select}");
        assert!(
            genre_list_statement().contains("FROM genres"),
            "{}",
            genre_list_statement()
        );
        assert!(
            !genre_list_statement().contains("FROM playlists"),
            "{}",
            genre_list_statement()
        );
        assert!(
            playlist_list_statement().contains("FROM playlists"),
            "{}",
            playlist_list_statement()
        );
        assert!(
            !playlist_list_statement().contains("FROM genres"),
            "{}",
            playlist_list_statement()
        );
        for sql in [
            genre_mutation_lookup_statement(),
            playlist_mutation_lookup_statement(),
        ] {
            assert!(sql.contains("(owner_user_id = $2) AS is_owner"), "{sql}");
            assert!(sql.contains("public_id = $1"), "{sql}");
            assert!(sql.contains("$1"), "{sql}");
        }
        for (sql, table, other_table) in [
            (genre_read_statement(), "FROM genres", "FROM playlists"),
            (
                genre_mutation_lookup_statement(),
                "FROM genres",
                "FROM playlists",
            ),
            (playlist_read_statement(), "FROM playlists", "FROM genres"),
            (
                playlist_mutation_lookup_statement(),
                "FROM playlists",
                "FROM genres",
            ),
        ] {
            assert!(
                sql.contains("WHERE public_id = $1 AND (owner_user_id = $2 OR is_public = TRUE)"),
                "{sql}"
            );
            assert_eq!(
                sql.matches("(owner_user_id = $2 OR is_public = TRUE)")
                    .count(),
                1,
                "{sql}"
            );
            assert!(sql.contains(table), "{sql}");
            assert!(!sql.contains(other_table), "{sql}");
            assert!(!sql.contains("OR TRUE"), "{sql}");
        }
    }

    #[test]
    fn write_statements_carry_the_account_deletion_fence_in_lock_order() {
        const FENCE: &str =
            "(SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL FOR SHARE) AS writer_fence";
        for sql in [
            genre_insert_statement(),
            genre_update_statement(),
            genre_delete_statement(),
            playlist_insert_statement(),
            playlist_update_statement(),
            playlist_delete_statement(),
        ] {
            assert_eq!(sql.matches(FENCE).count(), 1, "{sql}");
            assert!(!sql.contains("FOR UPDATE"), "{sql}");
            assert!(!sql.contains("NOWAIT"), "{sql}");
            assert!(!sql.contains("SKIP LOCKED"), "{sql}");
            assert!(!sql.contains("deleting_at IS NOT NULL"), "{sql}");
        }
        for (sql, qualified) in [
            (genre_update_statement(), "genres"),
            (genre_delete_statement(), "genres"),
            (playlist_update_statement(), "playlists"),
            (playlist_delete_statement(), "playlists"),
        ] {
            let fence_at = sql.find(FENCE).unwrap();
            let container_at = sql
                .find(&format!("WHERE {qualified}.public_id = $1"))
                .unwrap();
            assert!(
                fence_at < container_at,
                "user fence must precede the container predicate: {sql}"
            );
        }
        for sql in [genre_insert_statement(), playlist_insert_statement()] {
            assert!(
                sql.contains("FROM (SELECT id FROM users WHERE id = $2"),
                "{sql}"
            );
            assert!(!sql.contains("WHERE id = $1"), "{sql}");
        }
    }

    #[test]
    fn fenced_write_outcome_maps_rows_and_probe_to_stable_errors() {
        for probe in [Some(true), Some(false), None] {
            assert_eq!(fenced_write_outcome(1, probe), Ok(()), "{probe:?}");
        }
        assert_eq!(
            fenced_write_outcome(0, Some(true)),
            Err(LibraryError::AccountDeleting)
        );
        assert_eq!(LibraryError::AccountDeleting.http_status(), 409);
        assert_eq!(
            LibraryError::AccountDeleting.to_string(),
            "account is being deleted"
        );
        assert_eq!(
            fenced_write_outcome(0, Some(false)),
            Err(LibraryError::NotFound)
        );
        assert_eq!(fenced_write_outcome(0, None), Err(LibraryError::NotFound));
    }

    fn response_genre_rows() -> Vec<GenreRow> {
        vec![
            GenreRow {
                internal_id: 777,
                public_id: "g-own-priv".into(),
                owner_user_id: "user-alice".into(),
                name: "Jazz".into(),
                is_public: false,
            },
            GenreRow {
                internal_id: 888,
                public_id: "g-bob-pub".into(),
                owner_user_id: "user-bob".into(),
                name: "Rock".into(),
                is_public: true,
            },
        ]
    }

    fn response_playlist_rows() -> Vec<PlaylistRow> {
        vec![
            PlaylistRow {
                internal_id: 999,
                public_id: "p-own-priv".into(),
                owner_user_id: "user-alice".into(),
                name: "Mine".into(),
                items: vec!["track-1".into()],
                is_public: false,
            },
            PlaylistRow {
                internal_id: 111,
                public_id: "p-bob-pub".into(),
                owner_user_id: "user-bob".into(),
                name: "Party".into(),
                items: vec!["track-2".into()],
                is_public: true,
            },
        ]
    }

    #[test]
    fn responses_carry_only_public_id_and_true_visibility() {
        let genres = response_genre_rows();
        let own_genre = get_genre(Some("user-alice"), &genres, "g-own-priv").unwrap();
        assert_eq!(
            own_genre,
            GenreResponse {
                id: "g-own-priv".into(),
                name: "Jazz".into(),
                is_public: false,
            }
        );
        assert_ne!(own_genre.id, genres[0].internal_id.to_string());
        assert_eq!(
            get_genre(Some("user-alice"), &genres, "g-bob-pub").unwrap(),
            GenreResponse {
                id: "g-bob-pub".into(),
                name: "Rock".into(),
                is_public: true,
            }
        );
        assert_eq!(
            list_genres(Some("user-alice"), &genres).unwrap(),
            vec![
                GenreResponse {
                    id: "g-own-priv".into(),
                    name: "Jazz".into(),
                    is_public: false,
                },
                GenreResponse {
                    id: "g-bob-pub".into(),
                    name: "Rock".into(),
                    is_public: true,
                },
            ]
        );
        assert_eq!(
            list_genres_page(Some("user-alice"), &genres, 10, None).unwrap(),
            list_genres(Some("user-alice"), &genres).unwrap()
        );

        let playlists = response_playlist_rows();
        let own_playlist = get_playlist(Some("user-alice"), &playlists, "p-own-priv").unwrap();
        assert_eq!(
            own_playlist,
            PlaylistResponse {
                id: "p-own-priv".into(),
                name: "Mine".into(),
                items: vec!["track-1".into()],
                is_public: false,
            }
        );
        assert_ne!(own_playlist.id, playlists[0].internal_id.to_string());
        assert_eq!(
            get_playlist(Some("user-alice"), &playlists, "p-bob-pub").unwrap(),
            PlaylistResponse {
                id: "p-bob-pub".into(),
                name: "Party".into(),
                items: vec!["track-2".into()],
                is_public: true,
            }
        );
        assert_eq!(
            list_playlists(Some("user-alice"), &playlists).unwrap(),
            vec![
                PlaylistSummary {
                    id: "p-own-priv".into(),
                    name: "Mine".into(),
                    is_public: false,
                },
                PlaylistSummary {
                    id: "p-bob-pub".into(),
                    name: "Party".into(),
                    is_public: true,
                },
            ]
        );
        assert_eq!(
            list_playlists_page(Some("user-alice"), &playlists, 10, None).unwrap(),
            list_playlists(Some("user-alice"), &playlists).unwrap()
        );
        for json in [
            serde_json::to_string(&own_genre).unwrap(),
            serde_json::to_string(&own_playlist).unwrap(),
        ] {
            assert!(!json.contains("777"), "{json}");
            assert!(!json.contains("999"), "{json}");
            assert!(!json.contains("user-alice"), "{json}");
            assert!(!json.contains("owner"), "{json}");
        }
    }

    #[test]
    fn insert_intents_carry_caller_visibility_timestamp_and_fresh_ids() {
        for is_public in [true, false] {
            let genre =
                prepare_genre_insert(Some("user-alice"), "  Jazz  ", is_public, 42).unwrap();
            assert_eq!(
                genre,
                NewGenre {
                    public_id: genre.public_id.clone(),
                    owner_user_id: "user-alice".into(),
                    name: "Jazz".into(),
                    is_public,
                    created_at: 42,
                }
            );
            assert_eq!(genre.public_id.len(), 22);
            assert!(genre
                .public_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));

            let playlist = prepare_playlist_insert(
                Some("user-alice"),
                "  Party  ",
                vec!["  track-1  ".into()],
                is_public,
                7,
            )
            .unwrap();
            assert_eq!(
                playlist,
                NewPlaylist {
                    public_id: playlist.public_id.clone(),
                    owner_user_id: "user-alice".into(),
                    name: "Party".into(),
                    items: vec!["track-1".into()],
                    is_public,
                    created_at: 7,
                }
            );
            assert_eq!(playlist.public_id.len(), 22);
        }
        let genre_a = prepare_genre_insert(Some("user-alice"), "A", false, 1).unwrap();
        let genre_b = prepare_genre_insert(Some("user-alice"), "A", false, 1).unwrap();
        assert_ne!(genre_a.public_id, genre_b.public_id);
        let playlist_a =
            prepare_playlist_insert(Some("user-alice"), "A", vec![], false, 1).unwrap();
        let playlist_b =
            prepare_playlist_insert(Some("user-alice"), "A", vec![], false, 1).unwrap();
        assert_ne!(playlist_a.public_id, playlist_b.public_id);
    }

    #[test]
    fn insert_paths_validate_name_and_items_at_boundaries() {
        assert_eq!(
            prepare_genre_insert(None, "Jazz", false, 1),
            Err(LibraryError::Unauthorized)
        );
        assert_eq!(
            prepare_playlist_insert(None, "Party", vec![], false, 1),
            Err(LibraryError::Unauthorized)
        );
        let too_long = "x".repeat(121);
        let max_name = "x".repeat(120);
        let max_name_wide = "é".repeat(120);
        assert_eq!(max_name_wide.len(), 240);
        for bad in ["", "   ", too_long.as_str(), &"é".repeat(121)] {
            assert_eq!(
                prepare_genre_insert(Some("user-alice"), bad, false, 1),
                Err(LibraryError::Invalid),
                "genre name {bad:?}"
            );
            assert_eq!(
                prepare_playlist_insert(Some("user-alice"), bad, vec![], false, 1),
                Err(LibraryError::Invalid),
                "playlist name {bad:?}"
            );
        }
        for good in [max_name.as_str(), max_name_wide.as_str()] {
            assert!(prepare_genre_insert(Some("user-alice"), good, false, 1).is_ok());
            assert!(prepare_playlist_insert(Some("user-alice"), good, vec![], false, 1).is_ok());
        }
        let max_items: Vec<String> = (0..500).map(|i| format!("track-{i}")).collect();
        let ok = prepare_playlist_insert(Some("user-alice"), "P", max_items, false, 1).unwrap();
        assert_eq!(ok.items.len(), 500);
        let too_many: Vec<String> = (0..501).map(|i| format!("track-{i}")).collect();
        assert_eq!(
            prepare_playlist_insert(Some("user-alice"), "P", too_many, false, 1),
            Err(LibraryError::Invalid)
        );
        for bad_item in ["x".repeat(129), "é".repeat(129), "   ".to_string()] {
            assert_eq!(
                prepare_playlist_insert(Some("user-alice"), "P", vec![bad_item], false, 1),
                Err(LibraryError::Invalid)
            );
        }
        for good_item in ["x".repeat(128), "é".repeat(128)] {
            assert!(
                prepare_playlist_insert(Some("user-alice"), "P", vec![good_item], false, 1).is_ok()
            );
        }
    }

    fn own_genre_lookup() -> Option<MutationLookup> {
        Some(MutationLookup {
            public_id: "g-own-priv".into(),
            is_owner: true,
        })
    }

    fn own_playlist_lookup() -> Option<MutationLookup> {
        Some(MutationLookup {
            public_id: "p-own-priv".into(),
            is_owner: true,
        })
    }

    #[test]
    fn update_and_delete_intents_carry_caller_and_visibility() {
        let genres = response_genre_rows();
        let playlists = response_playlist_rows();
        for is_public in [true, false] {
            assert_eq!(
                authorize_genre_update_from_lookup(
                    Some("user-alice"),
                    own_genre_lookup(),
                    "  New  ",
                    is_public,
                )
                .unwrap(),
                GenreUpdate {
                    public_id: "g-own-priv".into(),
                    owner_user_id: "user-alice".into(),
                    name: "New".into(),
                    is_public,
                }
            );
            assert_eq!(
                authorize_genre_update(
                    Some("user-alice"),
                    &genres,
                    "g-own-priv",
                    "  New  ",
                    is_public,
                )
                .unwrap(),
                GenreUpdate {
                    public_id: "g-own-priv".into(),
                    owner_user_id: "user-alice".into(),
                    name: "New".into(),
                    is_public,
                }
            );
            assert_eq!(
                authorize_playlist_update_from_lookup(
                    Some("user-alice"),
                    own_playlist_lookup(),
                    "  New  ",
                    vec!["  track-9  ".into()],
                    is_public,
                )
                .unwrap(),
                PlaylistUpdate {
                    public_id: "p-own-priv".into(),
                    owner_user_id: "user-alice".into(),
                    name: "New".into(),
                    items: vec!["track-9".into()],
                    is_public,
                }
            );
            assert_eq!(
                authorize_playlist_update(
                    Some("user-alice"),
                    &playlists,
                    "p-own-priv",
                    "  New  ",
                    vec!["  track-9  ".into()],
                    is_public,
                )
                .unwrap(),
                PlaylistUpdate {
                    public_id: "p-own-priv".into(),
                    owner_user_id: "user-alice".into(),
                    name: "New".into(),
                    items: vec!["track-9".into()],
                    is_public,
                }
            );
        }
        assert_eq!(
            authorize_genre_delete_from_lookup(Some("user-alice"), own_genre_lookup()).unwrap(),
            GenreDelete {
                public_id: "g-own-priv".into(),
                owner_user_id: "user-alice".into(),
            }
        );
        assert_eq!(
            authorize_genre_delete(Some("user-alice"), &genres, "g-own-priv").unwrap(),
            GenreDelete {
                public_id: "g-own-priv".into(),
                owner_user_id: "user-alice".into(),
            }
        );
        assert_eq!(
            authorize_playlist_delete_from_lookup(Some("user-alice"), own_playlist_lookup())
                .unwrap(),
            PlaylistDelete {
                public_id: "p-own-priv".into(),
                owner_user_id: "user-alice".into(),
            }
        );
        assert_eq!(
            authorize_playlist_delete(Some("user-alice"), &playlists, "p-own-priv").unwrap(),
            PlaylistDelete {
                public_id: "p-own-priv".into(),
                owner_user_id: "user-alice".into(),
            }
        );
    }

    #[test]
    fn every_authorizer_requires_caller_first() {
        let genres = response_genre_rows();
        let playlists = response_playlist_rows();
        for caller in [None, Some("")] {
            assert_eq!(
                authorize_genre_update_from_lookup(caller, None, "X", true),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_genre_update_from_lookup(caller, own_genre_lookup(), "X", true),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_genre_delete_from_lookup(caller, None),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_genre_delete_from_lookup(caller, own_genre_lookup()),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_playlist_update_from_lookup(caller, None, "X", vec![], true),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_playlist_update_from_lookup(
                    caller,
                    own_playlist_lookup(),
                    "X",
                    vec![],
                    true
                ),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_playlist_delete_from_lookup(caller, None),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_playlist_delete_from_lookup(caller, own_playlist_lookup()),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_genre_update(caller, &genres, "g-own-priv", "X", true),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_genre_delete(caller, &genres, "g-own-priv"),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_playlist_update(caller, &playlists, "p-own-priv", "X", vec![], true),
                Err(LibraryError::Unauthorized)
            );
            assert_eq!(
                authorize_playlist_delete(caller, &playlists, "p-own-priv"),
                Err(LibraryError::Unauthorized)
            );
        }
        assert_eq!(
            authorize_playlist_update_from_lookup(None, own_playlist_lookup(), "", vec![], true),
            Err(LibraryError::Unauthorized)
        );
    }

    #[test]
    fn genre_pager_chains_and_both_pagers_hide_foreign_private_rows() {
        let mut genres: Vec<GenreRow> = (0..5)
            .map(|i| GenreRow {
                internal_id: i as i64 + 1,
                public_id: format!("g-chain-{i:02}"),
                owner_user_id: "user-bob".into(),
                name: format!("Chain {i}"),
                is_public: true,
            })
            .collect();
        genres.push(GenreRow {
            internal_id: 99,
            public_id: "z-bob-private".into(),
            owner_user_id: "user-bob".into(),
            name: "Secret".into(),
            is_public: false,
        });
        let first = list_genres_page(Some("user-alice"), &genres, 2, None).unwrap();
        assert_eq!(
            first.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            vec!["g-chain-04", "g-chain-03"]
        );
        let second = list_genres_page(
            Some("user-alice"),
            &genres,
            2,
            Some(&page_cursor("g-chain-03")),
        )
        .unwrap();
        assert_eq!(
            second.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            vec!["g-chain-02", "g-chain-01"]
        );
        let all = list_genres_page(Some("user-alice"), &genres, 50, None).unwrap();
        assert_eq!(all.len(), 5);
        assert!(all.iter().all(|row| row.id != "z-bob-private"));

        let mut playlists = many_playlist_rows(3);
        playlists.push(PlaylistRow {
            internal_id: 99,
            public_id: "z-bob-private".into(),
            owner_user_id: "user-bob".into(),
            name: "Secret".into(),
            items: vec!["hidden-track".into()],
            is_public: false,
        });
        let page = list_playlists_page(Some("user-alice"), &playlists, 50, None).unwrap();
        assert_eq!(page.len(), 3);
        assert!(page.iter().all(|row| row.id != "z-bob-private"));
        assert!(page.iter().all(|row| row.name != "Secret"));
    }
}
