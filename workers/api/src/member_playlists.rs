use serde_json::{json, Value};
use tokio_postgres::types::{ToSql, Type};

use crate::{
    handlers::{StoreError, SESSION_BINDING_PREFIX},
    postgres::{PgConnect, PgQuery},
};

pub const MAX_PLAYLISTS: i64 = 500;
pub const MAX_FOLDERS: i64 = 100;
pub const MAX_TRACKS: usize = 5000;
pub const MAX_MEMBER_TRACKS: i64 = 50_000;
pub const MAX_COVER_BYTES: usize = 100 * 1024;

type Arg<'a> = (&'a (dyn ToSql + Sync), Type);

pub struct ImportRow {
    pub local_id: String,
    pub name: String,
    pub tracks: Vec<String>,
}

/// A song as a member adds it: its recording and the published copy the page played, else the
/// edition the page showed it on. A song that names neither keeps no edition; none is guessed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewSong {
    pub track_mbid: String,
    pub copy: Option<String>,
    pub release_mbid: Option<String>,
    pub place: Option<Place>,
}

impl From<String> for NewSong {
    fn from(track_mbid: String) -> Self {
        Self {
            track_mbid,
            ..Self::default()
        }
    }
}

/// Disc and track number identifying a particular choice on a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub medium_no: i16,
    pub track_no: i16,
}

/// One row of a playlist from another service, in the order it was exported.
#[derive(Clone)]
pub enum ExportRow {
    Song {
        track_mbid: String,
        release_mbid: String,
        place: Option<Place>,
    },
    Unmatched {
        title: String,
        artist: String,
        album: String,
    },
}

pub enum Command<'a> {
    List,
    /// `daylist` is the slot a saved Daylist came from. A member has one playlist per slot, so saving
    /// it again, after a reload or a lost answer, finds the first and changes nothing.
    Create {
        name: String,
        description: String,
        folder_id: Option<String>,
        tracks: Vec<NewSong>,
        daylist: Option<String>,
    },
    Read(&'a str),
    ReadPublic(&'a str),
    SearchPublic {
        words: Vec<String>,
        phrase: String,
        limit: i64,
    },
    Patch {
        id: &'a str,
        name: Option<String>,
        description: Option<String>,
        is_public: Option<bool>,
        folder_id: Option<Option<String>>,
        session_id: &'a str,
    },
    Delete(&'a str),
    Duplicate(&'a str),
    AddTracks(&'a str, Vec<NewSong>),
    Enhance(&'a str, String, Vec<NewSong>),
    UndoEnhance(&'a str, String),
    RemoveTrack(&'a str, String),
    /// Chooses the place of one row, which must still hold this recording on this release and the
    /// place the caller saw, `None` for none. A page that is behind changes nothing.
    PlaceTrack {
        id: &'a str,
        entry: String,
        track_mbid: String,
        release_mbid: String,
        seen: Option<Place>,
        place: Place,
    },
    /// The new order, and the hash of the order it changes. If another device has saved a different one since, nothing changes.
    Reorder(&'a str, Vec<String>, Option<String>),
    SetCover(&'a str, Vec<u8>),
    ClearCover(&'a str),
    ReadCover(&'a str),
    CreateFolder(String),
    RenameFolder(&'a str, String),
    DeleteFolder(&'a str),
    Import(Vec<ImportRow>),
    /// A create or duplicate that answers with the playlist it already made when its key is sent again.
    Once(Vec<u8>, Box<Command<'a>>),
    Exported(String),
    ImportExport {
        key: String,
        name: String,
        rows: Vec<ExportRow>,
    },
}

pub enum Outcome {
    Done(Value),
    Cover(Vec<u8>),
    NotFound,
    Conflict,
    Invalid(&'static str),
    SignedOut,
}

pub fn is_cover(bytes: &[u8]) -> bool {
    if bytes.len() > MAX_COVER_BYTES
        || !bytes.starts_with(&[0xff, 0xd8, 0xff])
        || !bytes.ends_with(&[0xff, 0xd9])
    {
        return false;
    }
    let mut at = 2;
    while at + 4 <= bytes.len() {
        let marker = bytes[at + 1];
        if bytes[at] != 0xff {
            return false;
        }
        if marker == 0xff {
            at += 1;
            continue;
        }
        let length = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            return bytes.get(at + 5..at + 9) == Some(&[2, 0, 2, 0]);
        }
        if marker == 0xda || length < 2 {
            return false;
        }
        at += 2 + length;
    }
    false
}

macro_rules! summary {
    () => {
        "jsonb_build_object('id', p.id, 'name', p.name, 'description', p.description, \
         'is_public', p.is_public, 'folder_id', p.folder_id, \
         'track_count', (SELECT count(*) FROM public.member_playlist_entries e WHERE e.playlist_id = p.id), \
         'cover_url', CASE WHEN p.cover IS NULL THEN NULL \
           ELSE '/v1/playlist-covers/' || p.id || '/' || p.cover_version END, \
         'cover_version', p.cover_version, \
         'daylist', CASE WHEN starts_with(p.import_key, ' daylist:') THEN substr(p.import_key, 10) END, \
         'updated_at', p.updated_at)"
    };
}

// `entries` is sent only when `track_mbids` cannot describe the playlist: it
// names editions, repeats a recording or has an unmatched row.
macro_rules! track_list {
    () => {
        "jsonb_build_object('track_mbids', COALESCE((SELECT jsonb_agg(t.track_mbid ORDER BY t.position) \
         FROM public.member_playlist_tracks t WHERE t.playlist_id = p.id), '[]'::jsonb)) \
         || CASE WHEN EXISTS (SELECT 1 FROM public.member_playlist_entries e WHERE e.playlist_id = p.id \
             AND (e.release_mbid IS NOT NULL OR e.id IS DISTINCT FROM e.track_mbid)) \
           THEN jsonb_build_object('entries', (SELECT jsonb_agg( \
             jsonb_build_object('id', e.id, 'release_mbid', e.release_mbid, \
               'place', CASE WHEN e.medium_no IS NOT NULL THEN jsonb_build_object( \
                 'medium_no', e.medium_no, 'track_no', e.track_no) END) \
             || jsonb_strip_nulls(jsonb_build_object('track_mbid', e.track_mbid, \
               'title', e.title, 'artist', e.artist, 'album', e.album)) ORDER BY e.position, e.is_slot, e.id) \
             FROM public.member_playlist_entries e WHERE e.playlist_id = p.id)) \
           ELSE '{}'::jsonb END"
    };
}

const LIST: &str = concat!(
    "SELECT jsonb_build_object('folders', COALESCE((SELECT jsonb_agg(jsonb_build_object('id', f.id, 'name', f.name) \
       ORDER BY f.created_at, f.id) FROM public.member_playlist_folders f WHERE f.user_id = $1), '[]'::jsonb), \
     'playlists', COALESCE((SELECT jsonb_agg(",
    summary!(),
    " ORDER BY p.created_at DESC, p.id) FROM public.member_playlists p WHERE p.user_id = $1), '[]'::jsonb))::text"
);
const READ: &str = concat!(
    "SELECT (",
    summary!(),
    " || ",
    track_list!(),
    ")::text FROM public.member_playlists p WHERE p.user_id = $1 AND p.id = $2"
);
const SUMMARY: &str = concat!(
    "SELECT ",
    summary!(),
    "::text FROM public.member_playlists p WHERE p.user_id = $1 AND p.id = $2"
);
const SAVED_DAYLIST: &str = concat!(
    "SELECT ",
    summary!(),
    "::text FROM public.member_playlists p WHERE p.user_id = $1 AND p.import_key = $2"
);
const READ_PUBLIC: &str = concat!(
    "SELECT ((",
    summary!(),
    " - 'folder_id' - 'daylist' - 'cover_version') || ",
    track_list!(),
    ")::text FROM public.member_playlists p JOIN public.users u ON u.id = p.user_id \
     WHERE p.id = $1 AND p.is_public AND u.deleting_at IS NULL"
);
const SEARCH_PUBLIC: &str = concat!(
    "SELECT COALESCE(jsonb_agg(s.summary ORDER BY s.prefix DESC, s.updated_at DESC, s.id), '[]'::jsonb)::text \
     FROM (SELECT p.id, p.updated_at, starts_with(lower(normalize(p.name)), $2) AS prefix, (",
    summary!(),
    " - 'folder_id' - 'daylist' - 'cover_version') AS summary FROM public.member_playlists p JOIN public.users u ON u.id = p.user_id \
     WHERE p.is_public AND u.deleting_at IS NULL \
       AND NOT EXISTS (SELECT 1 FROM unnest($1::text[]) w WHERE position(w IN lower(normalize(p.name))) = 0) \
     ORDER BY prefix DESC, p.updated_at DESC, p.id LIMIT $3) s"
);
const READ_COVER: &str = "SELECT p.cover FROM public.member_playlists p \
    WHERE p.id = $2 AND p.cover IS NOT NULL AND (p.user_id = $1 OR (p.is_public AND EXISTS \
      (SELECT 1 FROM public.users u WHERE u.id = p.user_id AND u.deleting_at IS NULL)))";

const FENCE: &str =
    "SELECT 1 FROM public.users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE";
/// Only right after `FENCE`: a request can wait for that, and its sign-in can end meanwhile.
const SIGNED_IN: &str =
    "SELECT 1 FROM public.sessions WHERE id = $2 AND user_id = $1 AND NOT revoked";
const EARLIER_SIGN_IN: &str =
    "UPDATE public.sessions SET revoked = revoked OR $5 OR expires_at <= $4 \
    WHERE user_id = $1 AND sha256(sha256($2 || convert_to(id, 'UTF8'))) = $3 RETURNING revoked";
const OWNS_FOLDER: &str =
    "SELECT EXISTS (SELECT 1 FROM public.member_playlist_folders WHERE id = $2 AND user_id = $1)";
const COUNT_PLAYLISTS: &str = "SELECT count(*) FROM public.member_playlists WHERE user_id = $1";
const COUNT_FOLDERS: &str =
    "SELECT count(*) FROM public.member_playlist_folders WHERE user_id = $1";
const COUNT_TRACKS: &str =
    "SELECT count(*) FROM public.member_playlist_entries WHERE playlist_id = $1";
const COUNT_MEMBER_TRACKS: &str = "SELECT count(*) FROM public.member_playlist_entries e \
    JOIN public.member_playlists p ON p.id = e.playlist_id WHERE p.user_id = $1";
const INSERT_PLAYLIST: &str = "INSERT INTO public.member_playlists \
    (id, user_id, folder_id, name, description, created_at, updated_at, import_key) VALUES ($1, $2, $3, $4, $5, $6, $6, $7)";
const TOUCH: &str =
    "UPDATE public.member_playlists SET updated_at = $3 WHERE user_id = $1 AND id = $2";
const PATCH: &str = "UPDATE public.member_playlists SET name = COALESCE($3, name), \
    description = COALESCE($4, description), is_public = COALESCE($5, is_public), \
    folder_id = CASE WHEN $6 THEN $7 ELSE folder_id END, updated_at = $8 \
    WHERE user_id = $1 AND id = $2";
const DELETE: &str = "DELETE FROM public.member_playlists WHERE user_id = $1 AND id = $2";
const DUPLICATE: &str = "INSERT INTO public.member_playlists \
    (id, user_id, folder_id, name, description, cover, cover_version, created_at, updated_at) \
    SELECT $3, user_id, folder_id, left(name, 93) || ' (copy)', description, cover, cover_version, $4, $4 \
    FROM public.member_playlists WHERE user_id = $1 AND id = $2";
const COPY_TRACKS: &str = "INSERT INTO public.member_playlist_tracks \
    (playlist_id, track_mbid, release_mbid, medium_no, track_no, position, added_at) \
    SELECT $2, track_mbid, release_mbid, medium_no, track_no, position, $3 \
    FROM public.member_playlist_tracks WHERE playlist_id = $1";
const COPY_SLOTS: &str = "INSERT INTO public.member_playlist_slots \
    (playlist_id, track_mbid, release_mbid, title, artist, album, medium_no, track_no, position, added_at) \
    SELECT $2, track_mbid, release_mbid, title, artist, album, medium_no, track_no, position, $3 \
    FROM public.member_playlist_slots WHERE playlist_id = $1";
/// A song keeps the release and place of the copy it names, else the edition it was shown on.
const APPEND: &str = "INSERT INTO public.member_playlist_tracks \
    (playlist_id, track_mbid, release_mbid, medium_no, track_no, position, added_at, enhance_key) \
    SELECT $1, m.mbid, COALESCE(c.release_id::text, m.release), COALESCE(c.medium_no, m.disc), COALESCE(c.track_no, m.num), \
      (SELECT COALESCE(max(position) + 1, 0) FROM public.member_playlist_entries \
      WHERE playlist_id = $1) + row_number() OVER (ORDER BY m.ord) - 1, $3, $8 \
    FROM (SELECT DISTINCT ON (u.mbid) u.mbid, u.copy, u.release, u.disc, u.num, u.ord \
      FROM unnest($2::text[], $4::text[], $5::text[], $6::smallint[], $7::smallint[]) WITH ORDINALITY AS u(mbid, copy, release, disc, num, ord) \
      ORDER BY u.mbid, u.ord) m \
    LEFT JOIN public.tracks c ON c.id = m.copy::uuid AND c.mbid::text = m.mbid \
    WHERE NOT EXISTS (SELECT 1 FROM public.member_playlist_entries e \
      WHERE e.playlist_id = $1 AND e.track_mbid = m.mbid)";
const MADE_BY: &str = concat!(
    "SELECT ",
    summary!(),
    "::text FROM public.member_playlist_requests r \
     JOIN public.member_playlists p ON p.id = r.playlist_id AND p.user_id = r.user_id \
     WHERE r.user_id = $1 AND r.request_key = $2"
);
const KEEP_REQUEST: &str =
    "INSERT INTO public.member_playlist_requests (user_id, playlist_id, request_key) VALUES ($1, $2, $3)";
// The account fence serializes all writes before these statements run.
const CLAIM_BATCH: &str = "INSERT INTO public.member_playlist_batches (playlist_id, request_key) \
    VALUES ($1, $2) ON CONFLICT DO NOTHING";
const BATCH_TRACKS: &str = "SELECT jsonb_build_object('added_mbids', ARRAY(SELECT track_mbid \
    FROM public.member_playlist_tracks WHERE playlist_id = $1 AND enhance_key = $2 ORDER BY position))::text";
const UNDO_ENHANCE: &str = "DELETE FROM public.member_playlist_tracks \
    WHERE playlist_id = $1 AND enhance_key = $2";

const REMOVE: &str =
    "DELETE FROM public.member_playlist_tracks WHERE playlist_id = $1 AND track_mbid = $2";
const REMOVE_SLOT: &str =
    "DELETE FROM public.member_playlist_slots WHERE playlist_id = $1 AND id = $2";
const PLACE: &str = "UPDATE public.member_playlist_tracks SET medium_no = $5, track_no = $6 \
    WHERE playlist_id = $1 AND track_mbid = $2 AND track_mbid = $3 AND release_mbid = $4 \
      AND medium_no IS NOT DISTINCT FROM $7 AND track_no IS NOT DISTINCT FROM $8";
const PLACE_SLOT: &str = "UPDATE public.member_playlist_slots SET medium_no = $5, track_no = $6 \
    WHERE playlist_id = $1 AND id = $2 AND track_mbid = $3 AND release_mbid = $4 \
      AND medium_no IS NOT DISTINCT FROM $7 AND track_no IS NOT DISTINCT FROM $8";
const IS_PERMUTATION: &str = "SELECT (SELECT count(*) FROM unnest($2::text[])) \
      = (SELECT count(DISTINCT m) FROM unnest($2::text[]) AS m) \
    AND (SELECT count(*) FROM unnest($2::text[])) \
      = (SELECT count(*) FROM public.member_playlist_entries WHERE playlist_id = $1) \
    AND NOT EXISTS (SELECT 1 FROM unnest($2::text[]) AS m WHERE NOT EXISTS \
      (SELECT 1 FROM public.member_playlist_entries t WHERE t.playlist_id = $1 AND t.id = m)) \
    AND ($3::text IS NULL OR $3 = (SELECT encode(sha256(convert_to(string_agg(id, ',' ORDER BY position), 'UTF8')), 'hex') \
      FROM public.member_playlist_entries WHERE playlist_id = $1))";
const REORDER: &str = "UPDATE public.member_playlist_tracks t SET position = r.ord - 1 \
    FROM unnest($2::text[]) WITH ORDINALITY AS r(mbid, ord) \
    WHERE t.playlist_id = $1 AND t.track_mbid = r.mbid";
const REORDER_SLOTS: &str = "UPDATE public.member_playlist_slots s SET position = r.ord - 1 \
    FROM unnest($2::text[]) WITH ORDINALITY AS r(id, ord) \
    WHERE s.playlist_id = $1 AND s.id = r.id";
const SET_COVER: &str =
    "UPDATE public.member_playlists SET cover = $3, cover_version = cover_version + 1, \
    updated_at = $4 WHERE user_id = $1 AND id = $2";
const INSERT_FOLDER: &str =
    "INSERT INTO public.member_playlist_folders (id, user_id, name, created_at) VALUES ($1, $2, $3, $4)";
const RENAME_FOLDER: &str = "UPDATE public.member_playlist_folders SET name = $3 \
    WHERE user_id = $1 AND id = $2 RETURNING jsonb_build_object('id', id, 'name', name)::text";
const DELETE_FOLDER: &str =
    "DELETE FROM public.member_playlist_folders WHERE user_id = $1 AND id = $2";
const DELETED_IMPORTS: &str =
    "SELECT ARRAY(SELECT import_key FROM public.member_playlist_deletions \
    WHERE user_id = $1 AND import_key = ANY($2::text[]))";
const IMPORT_PLAYLIST: &str = "WITH made AS (INSERT INTO public.member_playlists \
      (id, user_id, name, import_key, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $5) \
      ON CONFLICT (user_id, import_key) DO NOTHING RETURNING id) \
    SELECT id, true FROM made UNION ALL \
    SELECT id, false FROM public.member_playlists \
      WHERE user_id = $2 AND import_key = $4 AND NOT EXISTS (SELECT 1 FROM made)";
const EXPORTED: &str = "SELECT jsonb_build_object('id', (SELECT id FROM public.member_playlists \
    WHERE user_id = $1 AND import_key = $2))::text";
/// A recording's first row goes to the table older builds read, every other row to a slot.
const APPEND_EXPORT: &str = "WITH entry AS (SELECT r.*, \
        row_number() OVER (PARTITION BY r.track_mbid ORDER BY r.ord) AS nth \
      FROM unnest($2::text[], $3::text[], $4::text[], $5::text[], $6::text[], $7::int2[], $8::int2[]) \
        WITH ORDINALITY AS r(track_mbid, release_mbid, title, artist, album, medium_no, track_no, ord)), \
    first AS (INSERT INTO public.member_playlist_tracks \
        (playlist_id, track_mbid, release_mbid, medium_no, track_no, position, added_at) \
      SELECT $1, track_mbid, release_mbid, medium_no, track_no, ord - 1, $9 FROM entry \
      WHERE track_mbid IS NOT NULL AND nth = 1) \
    INSERT INTO public.member_playlist_slots \
      (playlist_id, track_mbid, release_mbid, title, artist, album, medium_no, track_no, position, added_at) \
    SELECT $1, track_mbid, release_mbid, title, artist, album, medium_no, track_no, ord - 1, $9 FROM entry \
    WHERE track_mbid IS NULL OR nth > 1";

fn text<'a, T: ToSql + Sync>(value: &'a T) -> Arg<'a> {
    (value, Type::TEXT)
}

async fn document(
    db: &impl PgQuery,
    sql: &str,
    args: &[Arg<'_>],
) -> Result<Option<Value>, StoreError> {
    let Some(row) = db
        .query_typed_opt(sql, args)
        .await
        .map_err(|_| StoreError)?
    else {
        return Ok(None);
    };
    let body: &str = row.try_get(0).map_err(|_| StoreError)?;
    serde_json::from_str(body).map(Some).map_err(|_| StoreError)
}

async fn count(db: &impl PgQuery, sql: &str, key: &str) -> Result<i64, StoreError> {
    let row = db
        .query_typed_one(sql, &[text(&key)])
        .await
        .map_err(|_| StoreError)?;
    row.try_get(0).map_err(|_| StoreError)
}

async fn changed(db: &impl PgQuery, sql: &str, args: &[Arg<'_>]) -> Result<bool, StoreError> {
    Ok(db.execute_typed(sql, args).await.map_err(|_| StoreError)? > 0)
}

async fn touch(db: &impl PgQuery, user: &str, id: &str, now: i64) -> Result<bool, StoreError> {
    changed(db, TOUCH, &[text(&user), text(&id), (&now, Type::INT8)]).await
}

async fn playlist(db: &impl PgQuery, user: &str, id: &str) -> Result<Outcome, StoreError> {
    Ok(
        match document(db, SUMMARY, &[text(&user), text(&id)]).await? {
            Some(playlist) => Outcome::Done(playlist),
            None => Outcome::NotFound,
        },
    )
}

async fn folder_is_theirs(db: &impl PgQuery, user: &str, folder: &str) -> Result<bool, StoreError> {
    let row = db
        .query_typed_one(OWNS_FOLDER, &[text(&user), text(&folder)])
        .await
        .map_err(|_| StoreError)?;
    row.try_get(0).map_err(|_| StoreError)
}

async fn over_track_limit(
    db: &impl PgQuery,
    user: &str,
) -> Result<Option<&'static str>, StoreError> {
    Ok(
        (count(db, COUNT_MEMBER_TRACKS, user).await? > MAX_MEMBER_TRACKS)
            .then_some("too many tracks across playlists"),
    )
}

async fn append(
    db: &impl PgQuery,
    user: &str,
    id: &str,
    tracks: &[NewSong],
    key: Option<&str>,
    now: i64,
) -> Result<Option<&'static str>, StoreError> {
    let mbids: Vec<_> = tracks.iter().map(|s| s.track_mbid.as_str()).collect();
    let copies: Vec<_> = tracks.iter().map(|s| s.copy.as_deref()).collect();
    let releases: Vec<_> = tracks.iter().map(|s| s.release_mbid.as_deref()).collect();
    let discs: Vec<_> = tracks
        .iter()
        .map(|s| s.place.map(|p| p.medium_no))
        .collect();
    let numbers: Vec<_> = tracks.iter().map(|s| s.place.map(|p| p.track_no)).collect();
    let args = [
        text(&id),
        (&mbids, Type::TEXT_ARRAY),
        (&now, Type::INT8),
        (&copies, Type::TEXT_ARRAY),
        (&releases, Type::TEXT_ARRAY),
        (&discs, Type::INT2_ARRAY),
        (&numbers, Type::INT2_ARRAY),
        (&key, Type::TEXT),
    ];
    db.execute_typed(APPEND, &args)
        .await
        .map_err(|_| StoreError)?;
    over_limits(db, user, id).await
}

async fn over_limits(
    db: &impl PgQuery,
    user: &str,
    id: &str,
) -> Result<Option<&'static str>, StoreError> {
    let total = count(db, COUNT_TRACKS, id).await?;
    if !usize::try_from(total).is_ok_and(|total| total <= MAX_TRACKS) {
        return Ok(Some("playlist is full"));
    }
    over_track_limit(db, user).await
}

enum ImportEntry {
    Legacy(String),
    Export(ExportRow),
}

async fn append_import(
    db: &impl PgQuery,
    user: &str,
    id: &str,
    rows: impl Iterator<Item = ImportEntry>,
    now: i64,
) -> Result<Option<&'static str>, StoreError> {
    let (mut tracks, mut releases) = (Vec::new(), Vec::new());
    let (mut titles, mut artists, mut albums) = (Vec::new(), Vec::new(), Vec::new());
    let (mut discs, mut numbers) = (Vec::new(), Vec::new());
    for row in rows {
        let (track, release, place, title, artist, album) = match row {
            ImportEntry::Legacy(track) => (Some(track), None, None, None, None, None),
            ImportEntry::Export(ExportRow::Song {
                track_mbid,
                release_mbid,
                place,
            }) => (
                Some(track_mbid),
                Some(release_mbid),
                place,
                None,
                None,
                None,
            ),
            ImportEntry::Export(ExportRow::Unmatched {
                title,
                artist,
                album,
            }) => (None, None, None, Some(title), Some(artist), Some(album)),
        };
        tracks.push(track);
        releases.push(release);
        discs.push(place.map(|p| p.medium_no));
        numbers.push(place.map(|p| p.track_no));
        titles.push(title);
        artists.push(artist);
        albums.push(album);
    }
    let args = [
        text(&id),
        (&tracks, Type::TEXT_ARRAY),
        (&releases, Type::TEXT_ARRAY),
        (&titles, Type::TEXT_ARRAY),
        (&artists, Type::TEXT_ARRAY),
        (&albums, Type::TEXT_ARRAY),
        (&discs, Type::INT2_ARRAY),
        (&numbers, Type::INT2_ARRAY),
        (&now, Type::INT8),
    ];
    db.execute_typed(APPEND_EXPORT, &args)
        .await
        .map_err(|_| StoreError)?;
    over_limits(db, user, id).await
}

/// The playlist this import key names, and whether this call made it.
async fn claim_import(
    db: &impl PgQuery,
    user: &str,
    name: &str,
    key: &str,
    now: i64,
) -> Result<(String, bool), StoreError> {
    let fresh = crate::library::new_public_id().map_err(|_| StoreError)?;
    let args = [
        text(&fresh),
        text(&user),
        text(&name),
        text(&key),
        (&now, Type::INT8),
    ];
    let row = db
        .query_typed_one(IMPORT_PLAYLIST, &args)
        .await
        .map_err(|_| StoreError)?;
    Ok((
        row.try_get(0).map_err(|_| StoreError)?,
        row.try_get(1).map_err(|_| StoreError)?,
    ))
}

async fn insert_playlist(
    db: &impl PgQuery,
    user: &str,
    folder: Option<&str>,
    name: &str,
    description: &str,
    import_key: Option<&str>,
    now: i64,
) -> Result<String, StoreError> {
    let id = crate::library::new_public_id().map_err(|_| StoreError)?;
    let args = [
        text(&id),
        text(&user),
        (&folder, Type::TEXT),
        text(&name),
        text(&description),
        (&now, Type::INT8),
        (&import_key, Type::TEXT),
    ];
    db.execute_typed(INSERT_PLAYLIST, &args)
        .await
        .map_err(|_| StoreError)?;
    Ok(id)
}

pub async fn execute(
    db: &mut impl PgConnect,
    user: &str,
    now: u64,
    cmd: Command<'_>,
) -> Result<Outcome, StoreError> {
    match cmd {
        Command::List => {
            let list = document(&*db, LIST, &[text(&user)]).await?;
            return Ok(list.map_or(Outcome::NotFound, Outcome::Done));
        }
        Command::Read(id) => {
            let found = document(&*db, READ, &[text(&user), text(&id)]).await?;
            return Ok(found.map_or(Outcome::NotFound, Outcome::Done));
        }
        Command::ReadPublic(id) => {
            let found = document(&*db, READ_PUBLIC, &[text(&id)]).await?;
            return Ok(found.map_or(Outcome::NotFound, Outcome::Done));
        }
        Command::Exported(key) => {
            let found = document(&*db, EXPORTED, &[text(&user), text(&key)]).await?;
            return Ok(found.map_or(Outcome::NotFound, Outcome::Done));
        }
        Command::SearchPublic {
            words,
            phrase,
            limit,
        } => {
            let args: [Arg<'_>; 3] = [
                (&words, Type::TEXT_ARRAY),
                text(&phrase),
                (&limit, Type::INT8),
            ];
            let found = document(&*db, SEARCH_PUBLIC, &args).await?;
            return Ok(found.map_or(Outcome::NotFound, Outcome::Done));
        }
        Command::ReadCover(id) => {
            let row = db
                .query_typed_opt(READ_COVER, &[text(&user), text(&id)])
                .await
                .map_err(|_| StoreError)?;
            return Ok(match row {
                Some(row) => Outcome::Cover(row.try_get(0).map_err(|_| StoreError)?),
                None => Outcome::NotFound,
            });
        }
        _ => {}
    }
    let now = i64::try_from(now).map_err(|_| StoreError)?;
    let tx = db.read_committed().await.map_err(|_| StoreError)?;
    let account = tx.query_typed_opt(FENCE, &[text(&user)]).await;
    if account.map_err(|_| StoreError)?.is_none() {
        return Ok(Outcome::NotFound);
    }
    let outcome = match cmd {
        Command::Once(key, cmd) => once(&tx, user, now, &key, *cmd).await?,
        cmd => write(&tx, user, now, cmd).await?,
    };
    if matches!(outcome, Outcome::Done(_)) {
        tx.commit().await.map_err(|_| StoreError)?;
    }
    Ok(outcome)
}

/// What became of the sign-in with this mark: `None` if it was never this member's, else whether it has ended. `end` ends it.
/// A change of who can open a playlist takes the same lock and then looks at its sign-in again, so once this says that one has ended,
/// all it could change is in what the member reads next.
pub async fn earlier_sign_in(
    db: &mut impl PgConnect,
    user: &str,
    mark: &[u8],
    now: u64,
    end: bool,
) -> Result<Option<bool>, StoreError> {
    let now = i64::try_from(now).map_err(|_| StoreError)?;
    let tx = db.read_committed().await.map_err(|_| StoreError)?;
    let account = tx.query_typed_opt(FENCE, &[text(&user)]).await;
    if account.map_err(|_| StoreError)?.is_none() {
        return Ok(None);
    }
    let args = [
        text(&user),
        (&SESSION_BINDING_PREFIX, Type::BYTEA),
        (&mark, Type::BYTEA),
        (&now, Type::INT8),
        (&end, Type::BOOL),
    ];
    let row = tx.query_typed_opt(EARLIER_SIGN_IN, &args).await;
    let ended = (row.map_err(|_| StoreError)?)
        .map(|row| row.try_get(0).map_err(|_| StoreError))
        .transpose()?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(ended)
}

async fn write(
    tx: &impl PgQuery,
    user: &str,
    now: i64,
    cmd: Command<'_>,
) -> Result<Outcome, StoreError> {
    Ok(match cmd {
        Command::Create {
            name,
            description,
            folder_id,
            tracks,
            daylist,
        } => {
            // An import's key has no white space around it, so no import can have this one.
            let key = daylist.map(|slot| format!(" daylist:{slot}"));
            if let Some(key) = &key {
                let saved = document(tx, SAVED_DAYLIST, &[text(&user), text(key)]).await?;
                if let Some(saved) = saved {
                    return Ok(Outcome::Done(saved));
                }
            }
            if let Some(folder) = &folder_id {
                if !folder_is_theirs(tx, user, folder).await? {
                    return Ok(Outcome::Invalid("unknown folder"));
                }
            }
            let (folder, key) = (folder_id.as_deref(), key.as_deref());
            let id = insert_playlist(tx, user, folder, &name, &description, key, now).await?;
            if count(tx, COUNT_PLAYLISTS, user).await? > MAX_PLAYLISTS {
                return Ok(Outcome::Invalid("too many playlists"));
            }
            if let Some(why) = append(tx, user, &id, &tracks, None, now).await? {
                return Ok(Outcome::Invalid(why));
            }
            return playlist(tx, user, &id).await;
        }
        Command::Patch {
            id,
            name,
            description,
            is_public,
            folder_id,
            session_id,
        } => {
            if is_public.is_some() {
                let sign_in = [text(&user), text(&session_id)];
                let live = tx.query_typed_opt(SIGNED_IN, &sign_in).await;
                if live.map_err(|_| StoreError)?.is_none() {
                    return Ok(Outcome::SignedOut);
                }
            }
            if let Some(Some(folder)) = &folder_id {
                if !folder_is_theirs(tx, user, folder).await? {
                    return Ok(Outcome::Invalid("unknown folder"));
                }
            }
            let (moves, folder) = (folder_id.is_some(), folder_id.flatten());
            let args = [
                text(&user),
                text(&id),
                (&name, Type::TEXT),
                (&description, Type::TEXT),
                (&is_public, Type::BOOL),
                (&moves, Type::BOOL),
                (&folder, Type::TEXT),
                (&now, Type::INT8),
            ];
            if !changed(tx, PATCH, &args).await? {
                return Ok(Outcome::NotFound);
            }
            return playlist(tx, user, id).await;
        }
        Command::Delete(id) => {
            if !changed(tx, DELETE, &[text(&user), text(&id)]).await? {
                return Ok(Outcome::NotFound);
            }
            Outcome::Done(Value::Null)
        }
        Command::Duplicate(id) => {
            let copy = crate::library::new_public_id().map_err(|_| StoreError)?;
            let args = [text(&user), text(&id), text(&copy), (&now, Type::INT8)];
            if !changed(tx, DUPLICATE, &args).await? {
                return Ok(Outcome::NotFound);
            }
            let args = [text(&id), text(&copy), (&now, Type::INT8)];
            for copy in [COPY_TRACKS, COPY_SLOTS] {
                tx.execute_typed(copy, &args)
                    .await
                    .map_err(|_| StoreError)?;
            }
            if count(tx, COUNT_PLAYLISTS, user).await? > MAX_PLAYLISTS {
                return Ok(Outcome::Invalid("too many playlists"));
            }
            if let Some(why) = over_track_limit(tx, user).await? {
                return Ok(Outcome::Invalid(why));
            }
            return playlist(tx, user, &copy).await;
        }
        Command::AddTracks(id, tracks) => {
            if !touch(tx, user, id, now).await? {
                return Ok(Outcome::NotFound);
            }
            if let Some(why) = append(tx, user, id, &tracks, None, now).await? {
                return Ok(Outcome::Invalid(why));
            }
            return playlist(tx, user, id).await;
        }
        Command::Enhance(id, key, tracks) => {
            if !touch(tx, user, id, now).await? {
                return Ok(Outcome::NotFound);
            }
            let args = [text(&id), text(&key)];
            // A consumed key stays consumed even after Undo or individual removals.
            if changed(tx, CLAIM_BATCH, &args).await? {
                if let Some(why) = append(tx, user, id, &tracks, Some(&key), now).await? {
                    return Ok(Outcome::Invalid(why));
                }
            }
            let mut body = document(tx, READ, &[text(&user), text(&id)])
                .await?
                .ok_or(StoreError)?;
            body["added_mbids"] =
                document(tx, BATCH_TRACKS, &args).await?.ok_or(StoreError)?["added_mbids"].clone();
            Outcome::Done(body)
        }
        Command::UndoEnhance(id, key) => {
            if !touch(tx, user, id, now).await? {
                return Ok(Outcome::NotFound);
            }
            tx.execute_typed(UNDO_ENHANCE, &[text(&id), text(&key)])
                .await
                .map_err(|_| StoreError)?;
            Outcome::Done(
                document(tx, READ, &[text(&user), text(&id)])
                    .await?
                    .ok_or(StoreError)?,
            )
        }
        Command::RemoveTrack(id, mbid) => {
            if !touch(tx, user, id, now).await? {
                return Ok(Outcome::NotFound);
            }
            let args = [text(&id), text(&mbid)];
            if !changed(tx, REMOVE, &args).await? && !changed(tx, REMOVE_SLOT, &args).await? {
                return Ok(Outcome::NotFound);
            }
            Outcome::Done(Value::Null)
        }
        Command::PlaceTrack {
            id,
            entry,
            track_mbid,
            release_mbid,
            seen,
            place,
        } => {
            if !touch(tx, user, id, now).await? {
                return Ok(Outcome::NotFound);
            }
            let (seen_disc, seen_track) = (seen.map(|p| p.medium_no), seen.map(|p| p.track_no));
            let args = [
                text(&id),
                text(&entry),
                text(&track_mbid),
                text(&release_mbid),
                (&place.medium_no, Type::INT2),
                (&place.track_no, Type::INT2),
                (&seen_disc, Type::INT2),
                (&seen_track, Type::INT2),
            ];
            if !changed(tx, PLACE, &args).await? && !changed(tx, PLACE_SLOT, &args).await? {
                return Ok(Outcome::Conflict);
            }
            Outcome::Done(Value::Null)
        }
        Command::Reorder(id, tracks, from) => {
            if !touch(tx, user, id, now).await? {
                return Ok(Outcome::NotFound);
            }
            let args = [text(&id), (&tracks, Type::TEXT_ARRAY), (&from, Type::TEXT)];
            let valid = tx.query_typed_one(IS_PERMUTATION, &args).await;
            if !valid
                .map_err(|_| StoreError)?
                .try_get::<_, bool>(0)
                .map_err(|_| StoreError)?
            {
                return Ok(Outcome::Conflict);
            }
            for reorder in [REORDER, REORDER_SLOTS] {
                tx.execute_typed(reorder, &args[..2])
                    .await
                    .map_err(|_| StoreError)?;
            }
            Outcome::Done(Value::Null)
        }
        Command::SetCover(id, jpeg) => {
            let cover = Some(jpeg);
            let args = [
                text(&user),
                text(&id),
                (&cover, Type::BYTEA),
                (&now, Type::INT8),
            ];
            if !changed(tx, SET_COVER, &args).await? {
                return Ok(Outcome::NotFound);
            }
            return playlist(tx, user, id).await;
        }
        Command::ClearCover(id) => {
            let cover: Option<Vec<u8>> = None;
            let args = [
                text(&user),
                text(&id),
                (&cover, Type::BYTEA),
                (&now, Type::INT8),
            ];
            if !changed(tx, SET_COVER, &args).await? {
                return Ok(Outcome::NotFound);
            }
            return playlist(tx, user, id).await;
        }
        Command::CreateFolder(name) => {
            let id = crate::library::new_public_id().map_err(|_| StoreError)?;
            let args = [text(&id), text(&user), text(&name), (&now, Type::INT8)];
            tx.execute_typed(INSERT_FOLDER, &args)
                .await
                .map_err(|_| StoreError)?;
            if count(tx, COUNT_FOLDERS, user).await? > MAX_FOLDERS {
                return Ok(Outcome::Invalid("too many folders"));
            }
            Outcome::Done(json!({"id": id, "name": name}))
        }
        Command::RenameFolder(id, name) => {
            let args = [text(&user), text(&id), text(&name)];
            document(tx, RENAME_FOLDER, &args)
                .await?
                .map_or(Outcome::NotFound, Outcome::Done)
        }
        Command::DeleteFolder(id) => {
            if !changed(tx, DELETE_FOLDER, &[text(&user), text(&id)]).await? {
                return Ok(Outcome::NotFound);
            }
            Outcome::Done(Value::Null)
        }
        Command::Import(items) => {
            let keys: Vec<_> = items.iter().map(|item| item.local_id.as_str()).collect();
            let deleted: Vec<String> = tx
                .query_typed_one(DELETED_IMPORTS, &[text(&user), (&keys, Type::TEXT_ARRAY)])
                .await
                .map_err(|_| StoreError)?
                .try_get(0)
                .map_err(|_| StoreError)?;
            let mut mapping = Vec::with_capacity(items.len());
            for item in items {
                if deleted.contains(&item.local_id) {
                    mapping.push(json!({"local_id": item.local_id, "deleted": true}));
                    continue;
                }
                let (id, made) = claim_import(tx, user, &item.name, &item.local_id, now).await?;
                if made {
                    let rows = item.tracks.into_iter().map(ImportEntry::Legacy);
                    if let Some(why) = append_import(tx, user, &id, rows, now).await? {
                        return Ok(Outcome::Invalid(why));
                    }
                }
                // A retry can find a playlist made by an older, deduplicating API.
                let track_count = count(tx, COUNT_TRACKS, &id).await?;
                mapping
                    .push(json!({"local_id": item.local_id, "id": id, "track_count": track_count}));
            }
            if count(tx, COUNT_PLAYLISTS, user).await? > MAX_PLAYLISTS {
                return Ok(Outcome::Invalid("too many playlists"));
            }
            Outcome::Done(json!({"playlists": mapping}))
        }
        Command::ImportExport { key, name, rows } => {
            let (id, made) = claim_import(tx, user, &name, &key, now).await?;
            if made {
                let rows = rows.into_iter().map(ImportEntry::Export);
                if let Some(why) = append_import(tx, user, &id, rows, now).await? {
                    return Ok(Outcome::Invalid(why));
                }
                if count(tx, COUNT_PLAYLISTS, user).await? > MAX_PLAYLISTS {
                    return Ok(Outcome::Invalid("too many playlists"));
                }
            }
            Outcome::Done(json!({"id": id, "created": made}))
        }
        Command::List
        | Command::Exported(_)
        | Command::Read(_)
        | Command::ReadPublic(_)
        | Command::SearchPublic { .. }
        | Command::ReadCover(_)
        | Command::Once(..) => return Err(StoreError),
    })
}

/// The caller holds the account's row lock, so two sends of one request cannot both miss.
async fn once(
    tx: &impl PgQuery,
    user: &str,
    now: i64,
    key: &[u8],
    cmd: Command<'_>,
) -> Result<Outcome, StoreError> {
    let args = [text(&user), (&key, Type::BYTEA)];
    if let Some(made) = document(tx, MADE_BY, &args).await? {
        return Ok(Outcome::Done(made));
    }
    let outcome = write(tx, user, now, cmd).await?;
    if let Outcome::Done(made) = &outcome {
        let id = made["id"].as_str().ok_or(StoreError)?;
        let args = [text(&user), text(&id), (&key, Type::BYTEA)];
        if !changed(tx, KEEP_REQUEST, &args).await? {
            return Err(StoreError);
        }
    }
    Ok(outcome)
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
#[path = "member_playlists_postgres_tests.rs"]
mod postgres_tests;
