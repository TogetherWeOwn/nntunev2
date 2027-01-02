use super::*;
use crate::{
    catalogue_detail::{Kind, Page},
    catalogue_search::TrackHit,
    member_playlists::{
        is_cover, Command, ExportRow, ImportRow, NewSong, Outcome, Place, MAX_TRACKS,
    },
    native_rest::PlaylistRoute,
    playlist_import::{Names, Row, MAX_ROWS},
};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

const DEFAULT_NAME: &str = "New playlist";
const MAX_IMPORT: usize = 500;
const MAX_LABEL_CHARS: usize = 300;
const RECOMMEND_ARTISTS: usize = 3;
const RECOMMEND_POOL: usize = 400;

fn double_option<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(de).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateBody {
    name: Option<String>,
    description: Option<String>,
    folder_id: Option<String>,
    track_mbids: Option<Vec<String>>,
    request_key: Option<String>,
    tracks: Option<Vec<SongBody>>,
}

/// A song as the page had it: `track_id` is the copy it played, `release_mbid` the edition it
/// showed. `track_mbids` names songs without either.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SongBody {
    track_mbid: String,
    track_id: Option<String>,
    release_mbid: Option<String>,
    place: Option<Place>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SongsBody {
    request_key: Option<String>,
    track_mbids: Option<Vec<String>>,
    tracks: Option<Vec<SongBody>>,
}

fn new_songs(mbids: Option<Vec<String>>, songs: Option<Vec<SongBody>>) -> Option<Vec<NewSong>> {
    let id = |id: Option<String>| match id {
        Some(id) => is_mbid(&id).then(|| Some(id.to_ascii_lowercase())),
        None => Some(None),
    };
    match (mbids, songs) {
        (mbids, None) => Some(
            lower_mbids(mbids.unwrap_or_default())?
                .into_iter()
                .map(NewSong::from)
                .collect(),
        ),
        (None, Some(songs)) if songs.len() <= MAX_TRACKS => songs
            .into_iter()
            .map(|song| {
                if song.place.is_some_and(|p| {
                    song.release_mbid.is_none() || p.medium_no < 0 || p.track_no < 0
                }) {
                    return None;
                }
                Some(NewSong {
                    place: song.place,
                    track_mbid: id(Some(song.track_mbid))??,
                    copy: id(song.track_id)?,
                    release_mbid: id(song.release_mbid)?,
                })
            })
            .collect(),
        _ => None,
    }
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DuplicateBody {
    request_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchBody {
    name: Option<String>,
    description: Option<String>,
    is_public: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    folder_id: Option<Option<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameBody {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TracksBody {
    track_mbids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndoEnhanceBody {
    request_key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaceBody {
    track_mbid: String,
    release_mbid: String,
    /// The place the page showed, null for none: required, so no caller overwrites a choice it never saw.
    #[serde(default, deserialize_with = "double_option")]
    seen: Option<Option<Place>>,
    place: Place,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportBody {
    /// The sign-in whose playlists these are. The browser can have the cookie of another one by the time it sends them.
    /// It is in the body and not in a header, because an API that does not know it then refuses the request.
    /// An import that names none is refused too: it is of a page from before this, which can be of the member before.
    session_binding: Option<String>,
    playlists: Vec<ImportItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportKeyBody {
    /// The mark of the sign-in that the playlists are of.
    sign_in: String,
    nonce: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImportItem {
    local_id: String,
    name: String,
    track_mbids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewBody {
    source: String,
    rows: Vec<Names>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportBody {
    preview: String,
    source: String,
    name: String,
    rows: Vec<ExportRowBody>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum ExportRowBody {
    Song {
        track_mbid: String,
        release_mbid: String,
        #[serde(default)]
        place: Option<Place>,
    },
    Unmatched {
        title: String,
        artist: String,
        album: String,
    },
}

fn name_of(raw: &str) -> Option<String> {
    let name = raw.trim();
    ((1..=100).contains(&name.chars().count()) && !name.chars().any(char::is_control))
        .then(|| name.to_owned())
}

fn description_of(raw: &str) -> Option<String> {
    let text = raw.trim();
    (text.chars().count() <= 300 && !text.chars().any(|c| c.is_control() && c != '\n'))
        .then(|| text.to_owned())
}

fn is_mbid(mbid: &str) -> bool {
    crate::catalogue::is_catalogue_mbid(mbid)
}

fn lower_mbids(mbids: Vec<String>) -> Option<Vec<String>> {
    (mbids.len() <= MAX_TRACKS && mbids.iter().all(|m| is_mbid(m)))
        .then(|| mbids.iter().map(|m| m.to_ascii_lowercase()).collect())
}

/// The stored key covers the whole request, so a key sent with another one never answers with the wrong playlist.
pub(super) fn once<'a>(
    req: &Request,
    key: Option<String>,
    command: Command<'a>,
) -> Result<(u16, Command<'a>), Response> {
    let Some(key) = key else {
        return Ok((201, command));
    };
    if !is_mbid(&key) {
        return invalid("invalid request_key");
    }
    let body: serde_json::Value = json_body(req)?;
    let request = serde_json::json!([req.path, body]).to_string();
    let stored = Sha256::digest(request).to_vec();
    Ok((201, Command::Once(stored, Box::new(command))))
}

/// Serde structs also accept positional arrays without the object check.
fn json_body<T: for<'de> Deserialize<'de>>(req: &Request) -> Result<T, Response> {
    let object = req.body.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'{');
    parse_body(req)
        .filter(|_| object)
        .ok_or_else(|| validation_failed("invalid request body"))
}

fn invalid<T>(what: &str) -> Result<T, Response> {
    Err(validation_failed(what))
}

fn import_item(item: ImportItem) -> Option<ImportRow> {
    // Trimmed, so that no import takes the key of a saved Daylist, which starts with a space.
    let local_id = item.local_id.trim().to_owned();
    if local_id.is_empty() || local_id.chars().count() > 128 {
        return None;
    }
    let tracks = item
        .track_mbids
        .iter()
        .filter(|m| is_mbid(m))
        .map(|m| m.to_ascii_lowercase())
        .take(MAX_TRACKS + 1)
        .collect::<Vec<_>>();
    if tracks.len() > MAX_TRACKS {
        return None;
    }
    Some(ImportRow {
        local_id,
        name: imported_name(&item.name),
        tracks,
    })
}

fn label(raw: &str, max: usize) -> String {
    let visible = raw.trim().chars().filter(|c| !c.is_control());
    visible.take(max).collect()
}

fn imported_name(raw: &str) -> String {
    Some(label(raw, 100))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Untitled".into())
}

/// The import key of a file the browser hashed, so a retry finds the playlist it already made.
fn export_key(source: &str) -> Option<String> {
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    (source.len() == 64 && source.bytes().all(hex)).then(|| format!("export:{source}"))
}

fn export_row(row: ExportRowBody) -> Option<ExportRow> {
    match row {
        ExportRowBody::Song {
            track_mbid,
            release_mbid,
            place,
        } => (is_mbid(&track_mbid)
            && is_mbid(&release_mbid)
            && place.is_none_or(|p| p.medium_no >= 0 && p.track_no >= 0))
        .then(|| ExportRow::Song {
            track_mbid: track_mbid.to_ascii_lowercase(),
            release_mbid: release_mbid.to_ascii_lowercase(),
            place,
        }),
        ExportRowBody::Unmatched {
            title,
            artist,
            album,
        } => Some(label(&title, MAX_LABEL_CHARS))
            .filter(|title| !title.is_empty())
            .map(|title| ExportRow::Unmatched {
                title,
                artist: label(&artist, MAX_LABEL_CHARS),
                album: label(&album, MAX_LABEL_CHARS),
            }),
    }
}

fn folder_name(req: &Request) -> Result<String, Response> {
    let body: NameBody = json_body(req)?;
    name_of(&body.name).ok_or_else(|| validation_failed("invalid name"))
}

fn track_list(req: &Request) -> Result<Vec<String>, Response> {
    let body: TracksBody = json_body(req)?;
    lower_mbids(body.track_mbids).ok_or_else(|| validation_failed("invalid track_mbids"))
}

// A read-only preview issues a receipt for this sign-in and this source digest.
// A cookie change between preview and confirmation must never move a list.
fn preview_mac(
    secret: &[u8],
    claims: &SessionClaims,
    source: &str,
) -> Result<Hmac<sha2::Sha256>, Response> {
    let mut tag = Hmac::new_from_slice(secret).map_err(|_| unavailable())?;
    tag.update(b"nntune:playlist-preview:v1\0");
    tag.update(claims.session_id.as_bytes());
    tag.update(&[0]);
    tag.update(claims.user_id.as_bytes());
    tag.update(&[0]);
    tag.update(source.as_bytes());
    Ok(tag)
}

/// The slot in `?daylist=`. It is not in the body, so an API from before it still saves the Daylist.
fn daylist_slot(query: &str) -> Result<Option<String>, Response> {
    let slot = url::form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == "daylist");
    match slot {
        Some((_, slot)) if !crate::daylist_plan::is_slot_key(&slot) => {
            Err(validation_failed("invalid daylist"))
        }
        slot => Ok(slot.map(|(_, slot)| slot.into_owned())),
    }
}

/// The hash of the order that a new one changes, in `?from=`. It is not in the body, so an API from before it still saves the new order.
fn order_from(query: &str) -> Result<Option<String>, Response> {
    let from = url::form_urlencoded::parse(query.as_bytes()).find(|(name, _)| name == "from");
    match from {
        Some((_, hash)) if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Err(validation_failed("invalid from"))
        }
        from => Ok(from.map(|(_, hash)| hash.into_owned())),
    }
}

fn command<'a>(
    req: &'a Request,
    route: PlaylistRoute<'a>,
    query: &str,
    claims: &'a SessionClaims,
    secret: &[u8],
) -> Result<(u16, Command<'a>), Response> {
    use PlaylistRoute::*;
    Ok(match (req.method.as_str(), route) {
        ("GET", Playlists) => (200, Command::List),
        ("POST", Playlists) => {
            let body: CreateBody = json_body(req)?;
            let name = body
                .name
                .as_deref()
                .map_or(Some(DEFAULT_NAME.into()), name_of);
            let description = body
                .description
                .as_deref()
                .map_or(Some(String::new()), description_of);
            let tracks = new_songs(body.track_mbids, body.tracks);
            let (Some(name), Some(description), Some(tracks)) = (name, description, tracks) else {
                return invalid("invalid playlist");
            };
            once(
                req,
                body.request_key,
                Command::Create {
                    name,
                    description,
                    folder_id: body.folder_id,
                    tracks,
                    daylist: daylist_slot(query)?,
                },
            )?
        }
        ("POST", Import) => {
            let body: ImportBody = json_body(req)?;
            require_import_binding(claims, body.session_binding.as_deref())?;
            let items: Option<Vec<_>> = body.playlists.into_iter().map(import_item).collect();
            match items.filter(|items| items.len() <= MAX_IMPORT) {
                Some(items) => (200, Command::Import(items)),
                None => return invalid("invalid import"),
            }
        }
        ("POST", ImportExport) => {
            let body: ExportBody = json_body(req)?;
            let rows: Option<Vec<_>> = body.rows.into_iter().map(export_row).collect();
            let rows = rows.filter(|rows| (1..=MAX_TRACKS).contains(&rows.len()));
            let (Some(key), Some(rows)) = (export_key(&body.source), rows) else {
                return invalid("invalid import");
            };
            let receipt = preview_mac(secret, claims, &body.source)?;
            if !crate::b64::decode(&body.preview)
                .is_ok_and(|bytes| receipt.verify_slice(&bytes).is_ok())
            {
                return Err(json_response(
                    412,
                    serde_json::json!({"error":"preview required"}),
                ));
            }
            let name = imported_name(&body.name);
            (200, Command::ImportExport { key, name, rows })
        }
        ("GET", Playlist(id)) => (200, Command::Read(id)),
        ("PATCH", Playlist(id)) => {
            let body: PatchBody = json_body(req)?;
            let name = body.name.as_deref().map(name_of);
            let description = body.description.as_deref().map(description_of);
            if matches!(name, Some(None)) || matches!(description, Some(None)) {
                return invalid("invalid playlist");
            }
            let patch = Command::Patch {
                id,
                name: name.flatten(),
                description: description.flatten(),
                is_public: body.is_public,
                folder_id: body.folder_id,
                session_id: &claims.session_id,
            };
            (200, patch)
        }
        ("DELETE", Playlist(id)) => (204, Command::Delete(id)),
        ("POST", Duplicate(id)) => {
            let body: DuplicateBody = match req.body.is_empty() {
                true => DuplicateBody::default(),
                false => json_body(req)?,
            };
            once(req, body.request_key, Command::Duplicate(id))?
        }
        ("POST", Tracks(id)) => {
            let body: SongsBody = json_body(req)?;
            let tracks = (body.track_mbids.is_some() || body.tracks.is_some())
                .then(|| new_songs(body.track_mbids, body.tracks))
                .flatten();
            let Some(tracks) = tracks else {
                return Err(validation_failed("invalid track_mbids"));
            };
            match body.request_key {
                Some(key) if is_mbid(&key) && (1..=10).contains(&tracks.len()) => {
                    (200, Command::Enhance(id, key.to_ascii_lowercase(), tracks))
                }
                Some(_) => return invalid("invalid enhance batch"),
                None => (200, Command::AddTracks(id, tracks)),
            }
        }
        ("DELETE", Tracks(id)) => {
            let body: UndoEnhanceBody = json_body(req)?;
            if !is_mbid(&body.request_key) {
                return invalid("invalid request_key");
            }
            (
                200,
                Command::UndoEnhance(id, body.request_key.to_ascii_lowercase()),
            )
        }
        ("PUT", Order(id)) => (
            204,
            Command::Reorder(id, track_list(req)?, order_from(query)?),
        ),
        ("DELETE", Track(id, mbid)) if is_mbid(mbid) => {
            (204, Command::RemoveTrack(id, mbid.to_ascii_lowercase()))
        }
        ("PUT", Track(id, entry)) if is_mbid(entry) => {
            let body: PlaceBody = json_body(req)?;
            let Some(seen) = body.seen else {
                return invalid("invalid place");
            };
            let Some(ExportRow::Song {
                track_mbid,
                release_mbid,
                place: Some(place),
            }) = export_row(ExportRowBody::Song {
                track_mbid: body.track_mbid,
                release_mbid: body.release_mbid,
                place: Some(body.place),
            })
            else {
                return invalid("invalid place");
            };
            let entry = entry.to_ascii_lowercase();
            let place = Command::PlaceTrack {
                id,
                entry,
                track_mbid,
                release_mbid,
                seen,
                place,
            };
            (204, place)
        }
        ("PUT", Cover(id)) if is_cover(&req.body) => (200, Command::SetCover(id, req.body.clone())),
        ("PUT", Cover(_)) => return invalid("cover must be a 512x512 JPEG of at most 100 KB"),
        ("DELETE", Cover(id)) => (200, Command::ClearCover(id)),
        ("POST", Folders) => (201, Command::CreateFolder(folder_name(req)?)),
        ("PATCH", Folder(id)) => (200, Command::RenameFolder(id, folder_name(req)?)),
        ("DELETE", Folder(id)) => (204, Command::DeleteFolder(id)),
        ("GET", Public(id)) => (200, Command::ReadPublic(id)),
        _ => return Err(not_found()),
    })
}

pub(crate) fn search_command(raw: &str) -> Option<Command<'static>> {
    let (mut q, mut limit) = (None, None);
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        match &*name {
            "q" if q.is_none() => q = Some(crate::catalogue_search::typed(&value)),
            "limit" if limit.is_none() && value.bytes().all(|b| b.is_ascii_digit()) => {
                limit = Some(value.parse().unwrap_or(0))
            }
            _ => return None,
        }
    }
    let q =
        q.filter(|q| (2..=100).contains(&q.chars().count()) && !q.contains(char::is_control))?;
    let phrase = q.trim().to_lowercase();
    let words: Vec<String> = phrase
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    let limit = limit.unwrap_or(10);
    (1..=25).contains(&limit).then_some(Command::SearchPublic {
        words,
        phrase,
        limit,
    })
}

pub(super) async fn serve<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    route: PlaylistRoute<'_>,
    query: &str,
    sign_in: Option<&str>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (claims, _) = match member_data_authenticate(ctx, req, req.method != "GET").await {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    // A page that keeps note of who sent a change names that sign-in, and the cookie can be of a later one by now.
    if let Some(Err(resp)) = sign_in.map(|named| require_session_binding(&claims, Some(named))) {
        return resp;
    }
    if matches!(route, PlaylistRoute::Search) {
        return match (req.method.as_str(), search_command(query)) {
            ("GET", Some(Command::SearchPublic { words, .. })) if words.is_empty() => {
                json_response(200, serde_json::json!({"items": []}))
            }
            ("GET", Some(command)) => match ctx
                .store
                .member_playlists(&claims.user_id, ctx.now, command)
                .await
            {
                Ok(Outcome::Done(items)) => json_response(200, serde_json::json!({"items": items})),
                Ok(_) => not_found(),
                Err(_) => unavailable(),
            },
            ("GET", None) => validation_failed("invalid query"),
            _ => not_found(),
        };
    }
    if matches!(route, PlaylistRoute::ImportKey) {
        return match req.method.as_str() {
            "POST" => import_key(ctx, req, &claims)
                .await
                .unwrap_or_else(|resp| resp),
            _ => not_found(),
        };
    }
    if let PlaylistRoute::Recommendations(id) = route {
        return match req.method.as_str() {
            "GET" => recommendations(ctx, &claims.user_id, id, query).await,
            _ => not_found(),
        };
    }
    if let ("POST", PlaylistRoute::PreviewExport) = (req.method.as_str(), &route) {
        return preview_export(ctx, &claims, req)
            .await
            .unwrap_or_else(|resp| resp);
    }
    let (status, command) = match command(req, route, query, &claims, &ctx.cfg.session_secret) {
        Ok(found) => found,
        Err(resp) => return resp,
    };
    let detail = matches!(command, Command::Read(_) | Command::ReadPublic(_));
    let songs: Option<Vec<_>> = match &command {
        Command::ImportExport { rows, .. } => {
            let songs: HashSet<(String, String, Option<Place>)> = (rows.iter())
                .filter_map(|row| match row {
                    ExportRow::Song {
                        track_mbid,
                        release_mbid,
                        place,
                    } => Some((track_mbid.clone(), release_mbid.clone(), *place)),
                    ExportRow::Unmatched { .. } => None,
                })
                .collect();
            Some(songs.into_iter().collect())
        }
        Command::PlaceTrack {
            track_mbid,
            release_mbid,
            place,
            ..
        } => Some(vec![(
            track_mbid.clone(),
            release_mbid.clone(),
            Some(*place),
        )]),
        _ => None,
    };
    if let Some(songs) = songs {
        match ctx.store.recordings_on_releases(&songs).await {
            Ok(true) => {}
            Ok(false) => return validation_failed("a song is not on its release"),
            Err(_) => return unavailable(),
        }
    }
    match ctx
        .store
        .member_playlists(&claims.user_id, ctx.now, command)
        .await
    {
        Ok(Outcome::Done(serde_json::Value::Null)) => serialized_json_response(204, String::new()),
        Ok(Outcome::Done(body)) if detail => playlist_response(body, query),
        Ok(Outcome::Done(body)) => json_response(status, body),
        Ok(Outcome::NotFound | Outcome::Cover(_)) => not_found(),
        Ok(Outcome::Conflict) => {
            let error = crate::api_error::ApiError::by_code("conflict", "the list has changed");
            json_response(error.status, serde_json::json!(error))
        }
        Ok(Outcome::Invalid(what)) => validation_failed(what),
        Ok(Outcome::SignedOut) => generic_auth(),
        Err(_) => unavailable(),
    }
}

// Keep each serialized response within the shared web reader's byte limit.
// Library reads one entry per recording. A reader requesting positions gets
// the ordered entries instead, including repeats and unmatched labels.
const PLAYLIST_BYTES: usize = 1 << 20;

/// A playlist without `entries` keeps answering without them. Indexing would add a null, which a page from before playlist import refuses.
fn entries_mut(body: &mut serde_json::Value) -> Option<&mut Vec<serde_json::Value>> {
    body.get_mut("entries")?.as_array_mut()
}

fn playlist_response(mut body: serde_json::Value, query: &str) -> Response {
    use serde_json::json;
    use sha2::{Digest, Sha256};

    let Some(offset) = query.strip_prefix("positions=") else {
        if let Some(entries) = entries_mut(&mut body) {
            entries.retain(|e| e["id"] == e["track_mbid"]);
        }
        let mut wire = body.to_string();
        // Library cannot page. Drop empty places before any actual selections.
        // Even 5,000 distinct releases fit without optional disc annotations.
        for empty_only in [true, false] {
            if wire.len() <= PLAYLIST_BYTES {
                break;
            }
            if let Some(entries) = entries_mut(&mut body) {
                for entry in entries {
                    if empty_only && !entry["place"].is_null() {
                        continue;
                    }
                    if let Some(fields) = entry.as_object_mut() {
                        fields.remove("place");
                    }
                }
            }
            wire = body.to_string();
        }
        return bounded_playlist(wire);
    };
    let Ok(start) = offset.parse::<usize>() else {
        return validation_failed("invalid playlist offset");
    };
    let wire = body.to_string();
    if start == 0 && wire.len() <= PLAYLIST_BYTES {
        return serialized_json_response(200, wire);
    }
    let serde_json::Value::Array(entries) = body["entries"].take() else {
        return validation_failed("invalid playlist offset");
    };
    if start >= entries.len() || entries.len() > MAX_TRACKS {
        return validation_failed("invalid playlist offset");
    }
    // Timestamps have second precision. Never splice pages from different
    // orders, even if an edit has the same timestamp and row count.
    body["revision"] = json!(crate::b64::encode(&Sha256::digest(wire.as_bytes())));
    body["offset"] = json!(start);
    let mut remaining = PLAYLIST_BYTES.saturating_sub(body.to_string().len());
    let mut page = Vec::new();
    for entry in entries.into_iter().skip(start) {
        let bytes = entry.to_string().len() + 1;
        if bytes > remaining {
            break;
        }
        remaining -= bytes;
        page.push(entry);
    }
    if page.is_empty() {
        return unavailable();
    }
    body["entries"] = serde_json::Value::Array(page);
    bounded_playlist(body.to_string())
}

fn bounded_playlist(wire: String) -> Response {
    if wire.len() > PLAYLIST_BYTES {
        return unavailable();
    }
    serialized_json_response(200, wire)
}

/// Reads only: nothing is kept until the member confirms.
async fn preview_export<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    claims: &SessionClaims,
    req: &Request,
) -> Result<Response, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let user = &claims.user_id;
    let body: PreviewBody = json_body(req)?;
    let short = |row: &Names| {
        [&row.title, &row.artist, &row.album]
            .iter()
            .all(|name| name.chars().count() <= MAX_LABEL_CHARS)
    };
    let key = export_key(&body.source)
        .filter(|_| body.rows.len() <= MAX_ROWS && body.rows.iter().all(short))
        .ok_or_else(|| validation_failed("invalid import"))?;
    let imported = ctx
        .store
        .member_playlists(user, ctx.now, Command::Exported(key))
        .await;
    let Ok(Outcome::Done(imported)) = imported else {
        return Err(unavailable());
    };
    let choices = ctx.store.playlist_import_choices(&body.rows).await;
    let mut rows = choices.map_err(|_| unavailable())?;
    let recordings: HashSet<String> = (rows.iter().flatten())
        .map(|choice| choice.track_mbid.clone())
        .collect();
    let recordings: Vec<&str> = recordings.iter().map(String::as_str).collect();
    let available = available_recordings(ctx.store, ctx.cfg, user, None, &recordings)
        .await
        .map_err(|_| unavailable())?;
    let receipt = preview_mac(&ctx.cfg.session_secret, claims, &body.source)?;
    for choice in rows.iter_mut().flatten() {
        choice.set_playable(&available);
    }
    let rows: Vec<Row> = rows.into_iter().map(Row::from).collect();
    Ok(json_response(
        200,
        serde_json::json!({ "playlist_id": imported["id"], "rows": rows, "preview": crate::b64::encode(&receipt.finalize().into_bytes()) }),
    ))
}

/// The key that locks playlists which are still only in a browser. Whoever is signed in there can lock those of an earlier
/// sign-in with a new one. A key that was given out before opens them, so only the member of that sign-in gets it again.
async fn import_key<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    claims: &SessionClaims,
) -> Result<Response, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let body: ImportKeyBody = json_body(req)?;
    let bad = || validation_failed("invalid key request");
    let mark = decode_mark(&body.sign_in).ok_or_else(bad)?;
    let nonce = match body.nonce {
        None => {
            let fresh = crate::library::new_public_id().map_err(|_| unavailable())?;
            format!("{}.{fresh}", ctx.cfg.kek_version)
        }
        Some(nonce) => {
            let user = &claims.user_id;
            let theirs = mark[..] == session_mark(&claims.session_id)
                || (ctx.store.earlier_sign_in(user, &mark, ctx.now, false).await)
                    .map_err(|_| unavailable())?
                    .is_some();
            if !theirs {
                let error = crate::api_error::ApiError::forbidden("not your sign-in");
                return Err(json_response(error.status, serde_json::json!(error)));
            }
            nonce
        }
    };
    let kek = (nonce.split_once('.'))
        .and_then(|(version, _)| ctx.cfg.kek_by_version(version.parse().ok()?))
        .ok_or_else(bad)?;
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(kek).map_err(|_| unavailable())?;
    for part in [b"nntune:unsent-playlists:v1\0", &mark[..], nonce.as_bytes()] {
        mac.update(part);
    }
    let key = b64url_encode(&mac.finalize().into_bytes());
    Ok(json_response(
        200,
        serde_json::json!({"nonce": nonce, "key": key}),
    ))
}

async fn recommendations<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    user: &str,
    id: &str,
    query: &str,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let limit = match query {
        "" => Some(20),
        _ => query
            .strip_prefix("limit=")
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| (1..=50).contains(n)),
    };
    let Some(limit) = limit else {
        return validation_failed("invalid query");
    };
    let have: Vec<String> = match ctx
        .store
        .member_playlists(user, ctx.now, Command::Read(id))
        .await
    {
        Ok(Outcome::Done(playlist)) => {
            serde_json::from_value(playlist["track_mbids"].clone()).unwrap_or_default()
        }
        Ok(Outcome::NotFound) => return not_found(),
        _ => return unavailable(),
    };
    match recommend(ctx, user, &have, limit).await {
        Ok(tracks) => json_response(200, serde_json::json!({ "tracks": tracks })),
        Err(_) => unavailable(),
    }
}

async fn recommend<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    user: &str,
    have: &[String],
    limit: usize,
) -> Result<Vec<TrackHit>, StoreError>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    if have.is_empty() {
        return Ok(Vec::new());
    }
    let known: HashSet<&str> = have.iter().map(String::as_str).collect();
    let mut pools = Vec::new();
    for artist in ctx
        .store
        .catalogue_playlist_artists(have)
        .await?
        .iter()
        .take(RECOMMEND_ARTISTS)
    {
        if let Some(Page::Artist(page)) =
            ctx.store.catalogue_page(Kind::Artist, artist, None).await?
        {
            let fresh = |t: &TrackHit| !known.contains(t.mbid.as_str());
            pools.push(
                page.candidates
                    .into_iter()
                    .filter(fresh)
                    .take(RECOMMEND_POOL),
            );
        }
    }
    let mut mixed: Vec<TrackHit> = Vec::new();
    let mut seen = HashSet::new();
    loop {
        let before = mixed.len();
        for pool in &mut pools {
            if let Some(track) = pool.next() {
                if seen.insert(track.mbid.clone()) {
                    mixed.push(track);
                }
            }
        }
        if mixed.len() == before {
            break;
        }
    }
    let mbids: Vec<&str> = mixed.iter().map(|t| t.mbid.as_str()).collect();
    let available = available_recordings(ctx.store, ctx.cfg, user, None, &mbids).await?;
    for track in &mut mixed {
        track.show_playing(&available);
    }
    let mut shown = crate::catalogue_search::playable_first(mixed);
    shown.truncate(limit);
    let shown_ids: Vec<&str> = shown.iter().map(|t| t.mbid.as_str()).collect();
    let flags = crate::handlers::explicit_flags(ctx.store, &shown_ids).await;
    shown
        .iter_mut()
        .for_each(|t| t.explicit = crate::explicit_flag::mark(&flags, &t.mbid));
    let untitled: Vec<String> = shown
        .iter()
        .filter(|t| t.title.is_empty())
        .filter_map(|t| Some(format!("{} {}", t.mbid, t.release_mbid.as_ref()?)))
        .collect();
    if !untitled.is_empty() {
        let titles = ctx.store.catalogue_titles(&untitled).await?;
        shown.iter_mut().for_each(|t| t.set_title(&titles));
    }
    shown.retain(|t| !t.title.is_empty());
    Ok(shown)
}

pub(crate) async fn cover_image<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    id: &str,
) -> Result<Vec<u8>, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    if req.method != "GET" {
        return Err(not_found());
    }
    let (claims, _) = member_data_authenticate(ctx, req, false).await?;
    match ctx
        .store
        .member_playlists(&claims.user_id, ctx.now, Command::ReadCover(id))
        .await
    {
        Ok(Outcome::Cover(bytes)) => Ok(bytes),
        Ok(_) => Err(not_found()),
        Err(_) => Err(unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn legacy_import_keeps_each_valid_occurrence_in_order() {
        let a = "aaaaaaaa-0000-4000-8000-000000000000";
        let b = "bbbbbbbb-0000-4000-8000-000000000000";
        let row = import_item(ImportItem {
            local_id: "old".into(),
            name: "Old".into(),
            track_mbids: vec![a.into(), "queue-id".into(), b.into(), a.to_uppercase()],
        })
        .unwrap();
        assert_eq!(row.tracks, [a, b, a]);
    }

    #[test]
    #[cfg(not(feature = "browser-playback-worker"))]
    fn worker_forwards_the_requested_playlist_position() {
        for prefix in ["/v1/me/playlists", "/v1/public-playlists"] {
            let path = format!("{prefix}/abcdefghijklmnopqrstuv");
            let requested = format!("{path}?positions=4501");
            let routed = crate::worker_entry::route_path(worker::Method::Get, path, || {
                url::Url::parse(&format!("https://example.test{requested}")).ok()
            });
            assert_eq!(routed, requested);
        }
    }

    #[test]
    fn a_playlist_of_plain_songs_answers_without_entries() {
        let body = json!({"track_mbids":["song"],"track_count":1});
        let read = playlist_response(body.clone(), "");
        assert_eq!(serde_json::from_str::<Value>(&read.body).unwrap(), body);
    }

    #[test]
    fn large_reads_keep_the_edition_and_do_not_mix_occurrences_with_library_songs() {
        let songs: Vec<_> = (0..MAX_TRACKS - 1)
            .map(|n| format!("00000000-0000-4000-8000-{n:012}"))
            .collect();
        let mut rows: Vec<_> = songs
            .iter()
            .map(|id| {
                json!({
                    "id": id, "track_mbid": id, "release_mbid": songs[4],
                    "place": {"medium_no": 2, "track_no": 1}
                })
            })
            .collect();
        rows.push(json!({"id":"episode","title":"海".repeat(300)}));
        let body = json!({"track_mbids":songs,"entries":rows,"track_count":MAX_TRACKS});
        let read = |query: &str| {
            let response = playlist_response(body.clone(), query);
            assert_eq!(response.status, 200);
            assert!(response.body.len() <= PLAYLIST_BYTES);
            serde_json::from_str::<Value>(&response.body).unwrap()
        };
        let legacy = read("");
        assert_eq!(legacy["track_mbids"], body["track_mbids"]);
        assert_eq!(legacy["entries"].as_array().unwrap().len(), songs.len());
        for (i, entry) in legacy["entries"].as_array().unwrap().iter().enumerate() {
            assert_eq!(entry["id"], songs[i]);
            assert_eq!(entry["track_mbid"], songs[i]);
            assert_eq!(entry["release_mbid"], songs[4]);
        }
        let first = read("positions=0");
        let mut all = first["entries"].as_array().unwrap().clone();
        assert!(!all.is_empty() && all.len() < MAX_TRACKS);
        let last = read(&format!("positions={}", all.len()));
        assert_eq!(last["revision"], first["revision"]);
        assert_eq!(last["offset"], all.len());
        all.extend_from_slice(last["entries"].as_array().unwrap());
        assert_eq!(all, rows);
    }
}
