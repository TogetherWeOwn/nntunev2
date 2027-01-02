# nntune-api: accounts, auth, sessions, library

Rust core + Worker HTTP entry for NNTune v2 accounts/auth (passkeys +
email magic link), signed-cookie sessions, and the genre/playlist library. Compiles to native (tests)
and `wasm32` (Cloudflare Worker).

## Layout

```text
workers/api/
  src/lib.rs          # crate root + Worker fetch event
  src/session.rs      # HMAC-signed cookies: issue / verify / rotate
  src/auth.rs         # magic links, passkey challenge lifecycle, invite codes
  src/vault.rs        # envelope encryption, validation, SSRF guard, redaction
  src/webauthn.rs     # attestation/assertion verification (ES256 + EdDSA)
  src/handlers.rs     # framework-agnostic HTTP handlers over store traits
  src/worker_entry.rs # Hyperdrive Postgres, DoH DNS, socket dialer, mailer
  src/library.rs      # genres/playlists: opaque ids, owner-scoped authz
  src/ledger.rs       # per-play stream ledger: validated row intents, monthly folds, SQL
  src/b64.rs          # strict base64 helpers
  tests/              # acceptance + security-regression tests, including ledger property tests
  wrangler.toml.example  # Worker config template (no secrets)
```

`migrations/0002_auth_vault.sql` plus `0003` (library), `0004` (challenge
purpose), `0005` (atomic rate-limit slots and test leases), `0006` (account
deletion), `0007` (registration-challenge user foreign key), `0008`
(database-enforced challenge purpose: CHECK plus an immutability trigger),
`0009`–`0012` (metered admission ledger, atomic claim lease, claim-epoch
fencing, queued replay window), `0013` (session-bound reauth purpose),
`0015_kek_rotation` (vault `rewrapped_at` marker + `kek_version`
index, see `docs/security/kek-rotation.md` §2), `0018`
(staging-only `qa_issued_codes` outbox for the test-code seam below), `0019`
(native REST credentials),
`0020_stream_play_ledger.sql` (per-play stream ledger: validated row intents,
monthly folds, replay-safe parameterized SQL; NOT the ADR daily `usage_ledger`),
and `0021`–`0025` (billing, library artifacts, session
refresh retry and claim clock) define the app-target Postgres schema (PlanetScale via Hyperdrive;
targets per `migrations/manifest.toml`). The mirror-target `0001`
(MusicBrainz mirror base), `0014` (import resume cursors + dead-letter
queue), `0016` (release-to-track membership) and `0017` (replication
packet ledger) serve the mb mirror, not this worker (see
`workers/mb/README.md`). CI applies every migration to a throwaway
Postgres and runs `tests/sql/*.sql` against it
(`tests/run_migration_tests.sh`, `api-migrations` job in
`.github/workflows/ci.yml`). All queries are parameterized;
single-use claims execute the conditional `UPDATE ... RETURNING` prepared by
the core and require exactly one row before any response.

## Routes (all JSON, `Cache-Control: no-store`)

| Route | Purpose |
|---|---|
| `GET /healthz` | liveness only (no config detail) |
| `POST /v1/auth/passkey/register/start` / `finish` | passkey signup (purpose-bound challenge + emailed-token inbox proof; attestation `none` or packed self-attestation) |
| `POST /v1/auth/passkey/login/start` / `finish` | usernameless passkey login (empty `allow_credentials`; assertion + sign-count clone detection) |
| `POST /v1/auth/magic/start` / `finish` | email magic link (atomic per-email issuance reservation shared with register inbox proof; finish never replaces an existing session for a different account and echoes the signed-in account's own email for display) |
| `POST /v1/session/refresh` / `logout` / `revoke-all` | stored-session rotation/revocation |
| `POST /v1/session/reauthenticate/start` / `finish` | current-session-bound passkey proof and atomic single-session replacement |
| `POST /v1/plays` | issue an entitlement-bound play grant (cookie session + exact Origin only; `plays:write` scope admission alone does not authenticate the handler or deliver native play-event writes). Body `{track_id, session_id, play_id?, takeover?}`: `session_id` is required, a client-chosen lease-holder name of 1–128 bytes, compared for equality only. The response carries `stream_url`, the absolute `GET /play/{track_id}` URL on this environment's stream Worker, or `null` until `STREAM_PUBLIC_ORIGIN` names the reviewed stream origin of the API's own environment (`https://stream.nntune.com` for `https://nntune.com`, `https://stream-staging.nntune.com` for `https://staging.nntune.com`). Send the grant there as `Authorization: Bearer` |
| `GET /v1/tracks` | the caller's member track occurrences in `mb_track` key order (session or `library:read` bearer). With no query, the bare first-page array. With `?limit=1..100` and/or `?cursor=`, the envelope `{"items": [...], "next_cursor": ...}`, where `next_cursor` is a string or null; repeat with `cursor=next_cursor` until it is null. Keyset cursors never repeat a row or skip one that existed for the whole sweep. Unknown, repeated or malformed parameters answer 422 |
| `GET /v1/tracks/{recording_mbid}` | one recording in the `/v1/tracks` item shape (session or `library:read` bearer). A recording browser play can open reads `available: true` with its `track_id`; a recording in the caller's ledger that browser play cannot open reads the caller's first member occurrence with `available: false`; any other mirror recording reads its first mirror occurrence with `available: false` (with browser playback off, the caller's first member occurrence reads `available: true` and no `track_id`; a service key reads its private publication). `release_mbid`, `release`, `medium_no` and `track_no` are null when the copy that plays is on a release the mirror lacks. Malformed ids and ids the mirror lacks are the same 404. `explicit` (boolean) is present only when known, as on `/v1/search` |
| `GET /v1/releases/{mbid}` | any mirror release and its tracks in album order (session or `library:read` bearer); the release carries its nullable `release_group_mbid`, the `/v1/release-groups/{mbid}` id of its album, each track in the `/v1/tracks` item shape with `available` and, where browser play would open it, `track_id` set for the caller (a service key reads its private publication; with browser playback off, any other caller reads the library ledger). Malformed ids and releases the mirror lacks are the same 404 |
| `GET /v1/me/library`, `PUT` / `DELETE /v1/me/library/{kind}/{id}`, `PUT /v1/me/library/{kind}/{id}/pin`, `POST /v1/me/library/import` | the member's saved albums, followed artists (`kind` `album` or `artist`, id a lowercase MusicBrainz UUID) and saved playlists (`kind` `playlist`, id the client's UUID), newest saved first, with pin to top; cookie session only (writes also need the exact Origin), at most 500 items per member (a new one past that is 409 `library_full`). `PUT` upserts and keeps `saved_at` and `pinned_at`; `DELETE` is idempotent; pin of an unsaved item is 404. `import` adds only what is absent, keeps the device `saved_at` (ms), fills up to the cap newest first, and returns the whole list. Rows live in `member_library_items` and cascade with the account. A saved album's `art_path` is read as the cover its page shows today (`/v1/art/release/{id}/{size}`, the saved size kept); the stored value is not changed |
| `/v1/me/playlists`, `/v1/me/playlist-folders`, `/v1/public-playlists/{id}`, `/v1/playlist-covers/{id}/{n}` | a member's playlists and folders on their account (migration 0095), cookie session only (writes need the exact Origin; never an API key). Create, edit (name, description, public or private, folder), delete, duplicate, add, remove and reorder tracks (a non-permutation is 409, and so is an order with `?from=` when that is not the SHA-256 of the order there now: its recording MBIDs joined with commas), `POST /v1/me/playlists?daylist={slot}` (a saved Daylist: one playlist per slot, so a repeat answers 201 with the first one, unchanged; `daylist` is the slot in the owner's list and reads only), a 512x512 JPEG cover of at most 100 KiB stored in Postgres (`cover_version`, in the owner's reads only, grows with every change of it, also a removal), a one-time idempotent import of device-local playlists, at most 50,000 tracks across a member's playlists (over it is `validation_failed` 422), `GET /v1/search/playlists?q=&limit=` (public playlists whose name holds every word, newest first after names that start with the query; no owner, no folder), and `GET /v1/me/playlists/{id}/recommendations?limit=` (other tracks by the playlist's artists from the mirror, playable first, in the artist page's `top_tracks` row shape). Another member reads only a public playlist, with no owner identity; a private playlist or cover answers 404. The contract and limits are in the PARITY-PLAYLISTS handoff `API.md`; the code is `member_playlists.rs` (data), `member_playlists_http.rs` (routes) |
| `GET /v1/me/daylist?utc_offset=` | the Daylist: tracks for this part of the member's day (cookie session only, `private, no-store`). `utc_offset` is minutes east of UTC, -840 to 840, required (otherwise 422). Built from the member's own plays (30 seconds or more, outside private sessions, as in `/v1/me/history`) of the 90 days before the slot began, so it is stable within a slot (`morning` 05:00, `afternoon` 12:00, `evening` 17:00, `night` 22:00 local). Answers `{slot, part, title, subtitle, tracks, reason}`; `tracks` are 8 to 30 playable `/v1/tracks` rows, or empty with `reason` `no_history` or `not_enough_history` |
| `request_key` on `POST /v1/me/playlists` and `POST /v1/me/playlists/{id}/duplicate` | optional, a UUID the client makes for one create or duplicate and keeps until it is answered. The same request sent again with it answers 201 with the playlist the first one made, as it is now, and makes no second one (migration 0128). With another key, or without one, it makes another playlist. A key covers one member and one exact request. After that playlist is deleted, the request makes a new one |
| `POST /v1/me/devices/sync` / `POST /v1/me/devices/{device_id}/commands` / `DELETE /v1/me/devices/{device_id}` | Connect to a device, cookie session and exact Origin only, scoped to the caller's account: a player's presence poll, remote commands to another live device, and best-effort sign-off. See [Connected devices](../../docs/playback-leases.md#connected-devices) |
| `GET /v1/me/settings` / `PUT /v1/me/settings` | the member's saved choices, cookie session only (a `PUT` also needs the exact Origin and the `session_binding` that `GET` adds to its answer). Reads `{show_unavailable, tailored_recommendations, streaming_quality, mono_audio, country, birthday, gender, email_news, email_new_music, autoplay}`: true, true, `"auto"` (`"lossless"`, `"data_saver"`), false, null, null, null, false, false, true until saved. `PUT` is a partial update of at least one key (unknown keys, `null` on a flag and bad values answer 422; `null` clears `country`, `birthday` and `gender`) and returns the full object. `show_unavailable` is "Show songs we don't have yet": the web app sends `playable=1` on catalogue reads when it is false. `autoplay` is whether a queue that runs out keeps playing similar songs (`GET /v1/radio`). `tailored_recommendations` is the switch personal-mix builders honour (false means no listening history read for them): `GET /v1/me/daylist` and `GET /v1/me/mixes` answer an empty list with `reason` `tailored_off` |
| `GET`, `PUT` and `DELETE /v1/me/taste-exclusions` | tracks and playlists kept out of the member's taste profile, cookie session only (writes need the exact Origin and the `session_binding`). `GET` answers `{items: [{kind, target_id, created_at}], session_binding}`, newest first, at most 1000; `PUT {kind, target_id}` (`kind` is `track` or `playlist`) is idempotent and answers 422 past 1000 rows; `DELETE` answers `{cleared}`. History is never deleted |
| `POST /v1/me/export` | the member's data as a ZIP ([format v1](../../docs/account-export-format.md)), cookie session and exact Origin only, no body, 3 per hour per member. Answers `application/zip` with `Content-Disposition: attachment; filename="nntune-data-YYYY-MM-DD.zip"`; an account over the format's limits answers 413 and no partial archive |
| `GET /v1/me/mixes?follow=` | the member's personalised mixes, cookie session only, `Cache-Control: no-store`: `{"generated_for", "week", "mixes", "reason"}`. Computed on read, nothing stored: Daily Mix 1 to 6 (artists grouped by decade and country, known songs alternating with new ones), Discover, Release Radar, On Repeat, Repeat Rewind and Time Capsule, each `{id, kind, title, subtitle, tracks, missing}` with `tracks` (8 to 50 playable catalogue rows) and `missing` (at most 10 songs not playable yet, for Request; only on daily, Discover, Release Radar and Time Capsule). The same member, UTC day and history give the same answer: daily mixes rotate by day, Discover and Release Radar by ISO week. A song keeps its own artist and year, which the mix chose it by, and shows the release and place of the copy that plays: null on a release the mirror lacks, and left out when a release the mirror has does not list it there. A mix with fewer than 8 playable songs is left out; with fewer than 10 finished plays and no likes `reason` is `no_history` and `mixes` holds at most Discover. Discover puts the member's own artists first and fills up from the 300 songs published last to all members: up to 50 while the member knows (played or liked) fewer than 50 songs, and after that only when their own artists cannot give it 8. Those starter songs are read only then and reach no other mix. Reads the member's play ledger (streams of 30 seconds or more that they did not mark private, minus what they keep out of their taste, the same plays Daylist uses), likes and taste marks, then at most 3,000 candidate recordings (what they played or liked and some songs of the artists they favour) from the mirror and asks which of those are playable, never the whole catalogue; so apart from those starter songs the new songs in a mix are deep cuts and unheard songs by artists the member already knows. No other member's listening is read. `follow` is up to 50 comma-separated lowercase artist MBIDs the web app holds as saved artists; it is never stored. Other or repeated parameters and bad MBIDs answer 422 |
| `GET /v1/search?q=&type=&limit=&playable=` | popularity-ranked search of the MusicBrainz mirror's `mb_search_*` views (migration 0077), not only the caller's library (session or `library:read` bearer). Artists with fewer than 3 releases, albums with fewer than 2 and tracks on albums with fewer than 5 are not searchable. A single word matches titles by prefix; several words also match inside "title artist", in either order. Punctuation matches only itself however it is spelled: any dash for a hyphen, any form of an apostrophe or of a quote for that mark, and otherwise the ASCII or full-width form. `q` is 2 to 100 characters; `type` is `artist`, `album` or `track` and may repeat (none means all); `limit` is 1 to 25 per type, default 10, with no offset. Answers `{"query", "artists", "albums", "tracks"}`; each track carries `explicit` (true or false, omitted when unknown; stored by recording and filled after the response, never a call on the request path: first from a bracketed "(Explicit)" or "(Clean)" in the recording or release title, which is all free text the mirror holds, otherwise from Deezer by ISRC) and `available`, true when the caller can play it now, and, where browser play would open it, the `track_id` that play opens (a service key reads its private publication; with browser playback off, any other caller reads the library ledger). Albums are release groups; their `art_url` is the cover of the edition the album page shows this caller (`/v1/releases/{mbid}/art`, which falls back to the group's image), as it is on suggest, new releases, album charts and an artist's "Appears on" section. `playable=1` (once) keeps only what the caller can play: tracks that play, and albums and artists holding at least one such track (the best 100 matches of each kind are filtered, then trimmed to `limit`; artists are checked best ranked first, at most 25, in three rounds that stop once `limit` play, each by a cached read of its first 5,000 recordings; a lookup that fails, or is still running after 5 seconds, leaves that row out and does not fail the search); it is ignored for a service key and with browser playback off, and its answers are never cached. Unknown, repeated or malformed parameters answer 422. `q` may carry tags, taken out before the free text is matched: `artist:`, `album:` and `track:` (one word or a "quoted phrase"; a name or title contains it), `genre:` and `label:` (a whole name, one word or a "quoted phrase", case ignored: `genre:"hip hop"`, `label:warp`), `year:1997` or `year:1990-1999`, and `tag:new` (released this calendar year; the mirror holds only a year). A genre belongs to an artist (MusicBrainz genres), so `genre:` keeps that artist's artists, albums and tracks; a label belongs to releases, so `label:` keeps the albums with a release on it, and their tracks. Keys are case-insensitive, a repeated tag or a malformed one (`year:97`, `artist:`) stays free text, and a query of tags alone ranks by release count. A kind a tag cannot describe has no rows: `track:` leaves tracks only, `album:`, `label:`, `year:` and `tag:new` leave no artists, and with no word, name or title beside it a year, `tag:new`, `genre:` or `label:` leaves no tracks (it would probe the whole mirror); `album:` keeps the tracks of the ten most released matching albums, and `label:` reads a label's first 2000 releases (migration 0097 indexes them) |
| `GET /v1/me/hidden`, `PUT` / `DELETE /v1/me/hidden/{tracks\|artists}/{mbid}` | the member's hidden songs and blocked artists, cookie session only (a write also needs the exact Origin and the `session_binding`). `GET` answers `{"tracks": [{id, title, artist}], "artists": [{id, name}], session_binding}`, newest first. A `PUT` body is `{"title", "artist"}` for a song or `{"name"}` for an artist (1 to 200 characters, the labels the member saw); a repeat refreshes them. Both writes are idempotent. At 5000 rows a new item is refused with `validation_failed` |
| `GET /v1/search?q=&type=&limit=&playable=` | popularity-ranked search of the MusicBrainz mirror's `mb_search_*` views (migration 0077), not only the caller's library (session or `library:read` bearer). Artists with fewer than 3 releases, albums with fewer than 2 and tracks on albums with fewer than 5 are not searchable. A single word matches titles by prefix; several words also match inside "title artist", in either order. `q` is 2 to 100 characters; `type` is `artist`, `album` or `track` and may repeat (none means all); `limit` is 1 to 25 per type, default 10, with no offset. Answers `{"query", "artists", "albums", "tracks"}`; each track carries `explicit` (true or false, omitted when unknown; stored by recording and filled after the response, never a call on the request path: first from a bracketed "(Explicit)" or "(Clean)" in the recording or release title, which is all free text the mirror holds, otherwise from Deezer by ISRC) and `available`, true when the caller can play it now, and, where browser play would open it, the `track_id` that play opens (a service key reads its private publication; with browser playback off, any other caller reads the library ledger). Albums are release groups; their `art_url` is the cover of the edition the album page shows this caller (`/v1/releases/{mbid}/art`, which falls back to the group's image), as it is on suggest, new releases, album charts and an artist's "Appears on" section. `playable=1` (once) keeps only what the caller can play: tracks that play, and albums and artists holding at least one such track (the best 100 matches of each kind are filtered, then trimmed to `limit`; artists are checked best ranked first, at most 25, in three rounds that stop once `limit` play, each by a cached read of its first 5,000 recordings; a lookup that fails, or is still running after 5 seconds, leaves that row out and does not fail the search); it is ignored for a service key and with browser playback off, and its answers are never cached. Unknown, repeated or malformed parameters answer 422 |
| `GET /v1/search/suggest?q=&playable=` | typeahead for the search box, same callers as `/v1/search`. `q` is 2 to 50 characters; `playable=1` narrows as in `/v1/search`, reading three times as many rows of each kind (and its own cache entry), checking up to 9 artists in three rounds, and cutting back to 3 artists, 3 albums and 8 tracks; the whole answer, from the session read to the response, takes at most 2 seconds: the SQL, the playable checks, the flags and the covers each get what the steps before them left, and a row not verified by then is left out. Answers `{"query", "items"}` with at most 8 `{kind, mbid, title, subtitle, art_url?, album_mbid?, available?, explicit?}`: artists, then albums (from 4 characters), then tracks (from 5; playable first, `available` set); several words that no title starts with also find albums by "title artist". The catalogue part is cached per colo for 1 hour |
| `GET /v1/new-releases?type=&artists=&limit=&cursor=` | release groups from the whole MusicBrainz mirror, newest first (session or `library:read` bearer): `{"items", "next_cursor"}`. `type` is `all` (Album, Single and EP, the default), `album`, `single` or `ep`; `artists` is up to 50 comma-separated lowercase MBIDs; `limit` is 1 to 60, default 30; `cursor` is the opaque `next_cursor`. Each item is an album row of `/v1/artists/{mbid}` plus `release_mbid`, `release_date` and `available`, true when the caller can play any recording of the group. The mirror has only the release year, so `release_date` is null and the order is year, then MBID. The feed covers the last three calendar years; without `artists` a page can come back short with a `next_cursor`. Releases dated after the current year are left out. `genre`, unknown or repeated parameters and a bad cursor answer 422. The catalogue part of the feed without `artists` is cached per colo for 1 hour; a followed-artists feed is read straight from the mirror |
| `GET /v1/search/lyrics?q=&limit=&playable=` | tracks whose lyrics hold every word of `q`, same callers as `/v1/search`. `q` is 2 to 100 characters with at least three words (letters and digits; fewer answers 422 `validation_failed`); `limit` is 1 to 10, default 5; `playable=1` as above. Answers `{"items"}` best first, each a `/v1/search` track (`available`, `track_id`) plus `snippet`, the one matching line cut to 120 characters. Matches come from `public.track_lyrics_index` (migration 0090), written whenever a lyrics fetch is cached and kept past its hour, so only songs a member has opened lyrics for are found. A takedown deletes the track's rows, the lyrics switch off and any takedown row hide a hit at once, and nothing is cached. Tracks the mirror does not know are left out Each song carries `explicit` as on `/v1/search`. |
| `GET /v1/radio?seed=&limit=` | songs like the seeds that the caller can play, cookie session only (the web app's Autoplay and "start radio"). `seed` is given once: 1 to 10 distinct `kind:mbid` entries joined by commas, `kind` being `track` (a recording), `artist` or `album` (a release group, or a release, as `GET /v1/release-groups/{mbid}` takes it); `limit` is 1 to 100, default 50. Answers `{"seeds": [{kind, mbid, title, artist}], "items": [...]}`, the items shaped like `GET /v1/tracks/{mbid}` with `available` true and the `track_id` browser play opens. Items are only what browser play can open now, each song once, never a seed's own recording except that a first `track` seed leads when it plays. The order is fixed by the seeds and the library: the ingested songs (up to 20,000 of them) are ranked over a cached feature table (`radio_track_features`) that each request tops up with 60 songs it did not have yet, so a new library ranks only what is cached at first and fills in over the next requests, then the best few (three times `limit`, at most 300) are checked for playability and the first `limit` that play are kept, so a seed whose nearest songs are all unplayable can answer fewer than `limit`. Songs rank by same artist, same album, country, artist type and era against every seed, and repeat artists are pushed down so a radio is not one artist; MusicBrainz tags are never used. A song with the same title and artist as one already in the radio is skipped. An unknown seed answers 404, a mirror or database failure 503 (a failed cache write does not), with browser playback off an empty `seeds` and `items`; unknown, repeated or malformed parameters answer 422. The seeds' own mirror read is never cached Each song carries `explicit` as on `/v1/search`. |
| `GET /v1/artists/{mbid}?playable=` | an artist from the whole MusicBrainz mirror (session or `library:read` bearer): `{"artist", "albums", "top_tracks"}`. The discography lists one card per release group plus named expanded editions. It favours studio albums when the 500-card limit applies, then sorts by release date, newest first. Compilations and dated concert series have `type: "Compilation"`. The mirror lacks distribution rights and publication status, so the list uses release metadata and recording identifiers to screen out archival material. A release the web app can play for the member always keeps its card, with or without `playable=1`. The album page keeps the full version list. Card `mbid` identifies the group and `release_mbid` a representative pressing. Open the release when a group has separate edition cards. A lone `original` card opens the group so it can select the most playable version. MusicBrainz has no popularity data, so `top_tracks` (10, each with `available`, `track_id` and, when known, `explicit` as on `/v1/search`) are the tracks the caller can play first, then those of the artist's earliest Album-type releases, chosen from the artist's first 100 releases. `playable=1` lists only editions whose own page can play a track (the album page's rule, so a copy published under one edition does not keep another) and, as `top_tracks`, the artist's playable tracks. Malformed and unknown ids are the same 404. Rows of `top_tracks` carry `plays`, and `artist` carries `monthly_listeners` (listeners over the last 30 days), each only when at least 3 distinct members stand behind it (listeners are rounded to the nearest 5); they are absent otherwise or when the count read fails. The mirror reads behind it, `/extras`, `/pick`, `/sections/{section}`, `/v1/release-groups/{mbid}` (not with `playable=1`, which is the caller's own) and the `/about`, `/related`, `/info` and `/v1/genres` reads, are shared catalogue data and are cached per colo for 1 hour; what a caller can play is always read fresh |
| `GET /v1/charts/tracks/{day,week}`, `GET /v1/charts/albums/{day,week}`, `GET /v1/charts/trending` | what members play, as counts (session only; no API key). Answers `{"period", "generated_at", "items"}` with at most 50 `{rank, plays, track}` (albums: `album`, the `/v1/search` row shapes), tracks only when the caller can play them. Plays come from `stream_play_ledger` (30 s or more), minus private-session plays (`private_plays`) and service-account plays; a track or album shows only when at least 3 distinct members played it, and nothing else about members is returned. `trending` lists tracks added in the last 14 days, newest first after plays, and shows `plays: 0` unless 3 members played one. The ranked rows are cached per colo for 15 minutes Each song carries `explicit` as on `/v1/search`. |
| `GET /v1/artists/{mbid}/extras` | the artist page's About card (session or `library:read` bearer): `{"about"}`, the MusicBrainz `type`, `country` code and up to 8 official `links` (`{label, url}`, http and https only, the first URL of each label). Cheap mirror reads only, so it never waits on the shelves or the pick. Malformed and unknown ids are the same 404 |
| `GET /v1/artists/{mbid}/pick` | the Artist pick: `{"pick"}`, the artist's recording that most distinct members played (a track row with `available` and `track_id`), or null. The lookup is bounded to the artist's first 300 recordings, so it never builds the caller's whole playable catalogue. It needs at least 2 members, ignores private plays, and is null for a bearer or with browser playback off. Malformed and unknown ids are the same 404, a failed read is a 503 |
| `GET /v1/artists/{mbid}/sections/{section}` | one list in full, up to 100 items: `section` is `appears-on` (album rows) or `fans-also-like` (artist rows); answers `{"artist", "section", "items"}`: `appears-on` is the release groups holding a recording the artist is credited on but whose release is not theirs, newest first; `fans-also-like` is the artists credited beside them, most shared recordings first (CC0 credits only, no tags), both empty until `mb_recording_credit` is loaded; the artist page shows the first 6 and links to the rest. Other sections, malformed and unknown ids are the same 404 |
| `GET /v1/release-groups/{mbid}?playable=` | one edition of an album from the whole mirror (session or `library:read` bearer): `{"album", "tracks", "versions"}`. An edition is the releases with the same tracklist and year; a release with no year stands alone. A release id opens its own edition and stays `album.release_mbid`; a group id opens the edition with the most playable tracks, then the fewest unplayable, then the earliest. `tracks` play the edition's own copies or copies outside the album, never another edition's; a track only another edition plays is flagged `other_version`. `versions` lists the editions, up to 200 and 6000 tracks with the opened one always included, each with its track and playable counts. `playable=1` drops the rows that cannot be played. Malformed and unknown ids are the same 404. Track rows carry `plays` under the same rule as the artist page. Each song carries `explicit` as on `/v1/search`. |
| `GET /v1/release-groups/{mbid}/art` | cover art for any release group, not only members' (session or `library:read` bearer) |
| `GET /v1/share/{kind}/{mbid}` | the facts a link preview needs, with no session or `Authorization` read: `kind` is `track` (recording), `album` (release group) or `artist`. Answers `{kind, mbid, title, artist, album, year, art_url}` (`artist` is null for an artist, `album` only for a track, `year` null for an artist; `art_url` is a `/v1/art` path), with `cache-control: public, max-age=300, s-maxage=3600`. Read from the mirror only, one query, and kept per colo for an hour. A malformed or unknown id, another kind, an extra segment and any query string are the plain 404; no `OPTIONS` or CORS |
| `GET /v1/artists/{mbid}/about` | an artist's area, begin area, life span (dates keep MusicBrainz's `YYYY`, `YYYY-MM` or `YYYY-MM-DD` precision), up to 20 aliases (primary first), up to 8 genres (Wikidata P136, no votes) and official-site links, from the `mb_*` extras tables (session or `library:read` bearer). An artist the mirror lacks, or a malformed id, is the same 404; one with no extras rows answers empty fields |
| `GET /v1/artists/{mbid}/related?limit=` | related artists, `limit` 1 to 30 (default 12): members, groups, collaborations, then bands that share a member, each with its `reason`. Built from MusicBrainz artist relationships, not listening |
| `GET /v1/genres` and `GET /v1/genres/{mbid}/artists?limit=&cursor=` | every genre that has an artist with its `artist_count`, in name order; and one genre's artists in name order, `limit` 1 to 60 (default 30), `next_cursor` echoed back as `cursor`. A bad query or cursor answers 422 |
| `GET /v1/release-groups/{mbid}/info` | primary and secondary types, first release date, and the genres of the album's artist, with one release's date, country and labels. A release id also opens it and names that release; a group id names its earliest release |
| `GET /v1/tracks/{mbid}/credits` | a recording's relationship credits grouped by role (`detail` is the instrument or vocal text) and its works with their composers, lyricists and writers |
| `POST /v1/plays/heartbeat` | renew the current playback lease (cookie session + exact Origin; not a bearer-scoped operation) |
| `POST /v1/credentials` | mint a native REST credential (session-only, fresh-session step-up; secret rendered once in the 201 body, never stored or listed; rejects zero TTL and scope lists longer than the defined vocabulary with 422 `validation_failed`) |
| `GET /v1/credentials` | list the caller's native REST credentials (session-only, ordinary session; ids and metadata only, no secrets) |
| `DELETE /v1/credentials/{id}` | revoke one credential by id (session-only, fresh-session step-up; single-segment id, idempotent) |
| `POST /api/test-codes` (staging-only seam, no `OPTIONS` arm — see below) | returns the issued signup code for an `example.test` mailbox without minting; fail-closed 404/401 outside the staging posture |
| `POST /api/test-accounts` (staging-only seam, no `OPTIONS` arm — see below) | mints a fresh `example.test` account and returns `{"email", "session"}` (the session cookie value) in a 201; same gates and fail-closed 404/401 as `/api/test-codes` |

`OPTIONS` on any listed route (and the scope-map-served native paths, never
the staging-only `POST /api/test-codes` and `POST /api/test-accounts` seams) answers an empty 204. Credentialed CORS
headers (`Access-Control-Allow-Origin`, never `*`) are emitted only when
the request `Origin` exactly equals the configured origin; any other
origin gets none, so cross-origin JSON posts die at preflight. The web
client speaks exactly these routes and bodies: every body-bearing route
is pinned by `workers/api/tests/fixtures/api-web-contract.json` from
both sides — the vitest client suite asserts the exact wire body each
client builder sends, and the Rust handlers suite asserts each route is
served and each fixture wire body deserializes into the handler's
`deny_unknown_fields` body struct. The emailed magic link lands on the
web app's `/auth/magic` page; the webhook payload carries both the link
and the raw token (printed as the code the signup step asks for). That
page never auto-redeems (login CSRF): it scrubs the token from the URL
and waits for an explicit confirm, `magic/finish` refuses to swap an
existing session for a different account without burning the token,
and no user provider setup is offered. A swap-guarded failure always offers sign-out
(`POST /v1/session/logout`), after which the unspent link redeems; it
names the still-signed-in account only when this browser tab knows it
(the display-only sessionStorage label), otherwise it says to sign out
first when signed in elsewhere. A failed sign-out keeps the button and
shows "Could not sign out. Try again." instead of success. Typo-class register failures (wrong emailed code, wrong
invite code) are pre-validated before either single-use claim, so a
corrected retry against the same challenge still enrolls.

Generic errors only: auth `401 {"error":"check your email and try
again"}`, internal
`500 {"error":"internal error"}`. Cookie-authenticated mutations also
require an exact `Origin` header match and the header `x-nntune-page`, or they
answer `412`. Signing in, refreshing the session and signing out do not need it.
See `docs/track-requests.md`.

`PUT` and `DELETE /v1/me/likes/track/{target_id}` also require the
`x-nntune-session-binding` request header. Use the `session_binding` verified
for the initiating Library scope; the header is a precondition, not a
credential. After the cookie and exact Origin checks, a missing or mismatched
binding returns `412 {"error":"session binding mismatch"}` before looking up
the track. Credentialed preflight for the configured origin allows the header.
On success both methods return 200: PUT returns `{target_id, liked_at}` and
DELETE returns `{target_id, liked: false}`. The receipt uses the resolved ID;
exact member job IDs keep their case.

`PUT` and `DELETE` below `/v1/me/hidden/`, `PUT /v1/me/settings`, and `PUT` and
`DELETE /v1/me/taste-exclusions` require the same header. Use the `session_binding`
from `GET /v1/me/hidden`, `GET /v1/me/settings` or `GET /v1/me/taste-exclusions`, so a
change goes to the listener whose choices the page shows. A binding of another session answers the same `412`, and a
missing one answers `412 {"error":"this page is from an older web app, reload it"}`.
Both store nothing.

Library taste controls use `GET`, `PUT` and `DELETE /v1/me/taste/session`
with the same binding header and `412` precondition. Mutations still require
an exact Origin. Request bodies match the legacy `/v1/me/taste` contract, but
submit the exact validated storage ID: the Library path refuses aliases that
would resolve to a different ID. Use the resolved recording MBID when present;
otherwise preserve the opaque member job ID verbatim. Every 200 response adds
`session_binding` to the legacy JSON shape, and DELETE also echoes `kind` and
`target_id` even when `cleared` is false. GET still filters expired snoozes.
Validate the proof and receipt before publishing account state; do not fall
back to `/v1/me/taste` or automatically retry a mutation. The legacy route's
requests and receipts are unchanged.

### Bound web playback contract

Send that same verified binding on `PUT /v1/me/private-session`,
`POST /v1/plays`, and `POST /v1/plays/heartbeat`. A supplied mismatch returns
412 before a privacy or lease write. Headerless callers keep existing behavior.
The future web transport must always send the binding, and retire its
in-memory playback session when the auth session changes.

Use one browser-generated playback `session_id` for all three calls, distinct
from the auth cookie and from the server-issued `play_id`. A new start omits
`play_id`. A bound continuation with `play_id` either extends that exact play
or returns 409 without a replacement grant. Privacy changes apply only to new
starts; neither continuation nor heartbeat reclassifies a play.

The Library's legacy and demo audio URLs are not protected playback sources.
Do not expose a privacy toggle for them. The stream Worker requires a bearer
header, which a native audio `src` cannot attach. Wiring needs an explicit
protected source and byte transport that keeps the grant out of URLs, logs,
queue data, and persisted storage. Catalogue refresh is not a grant request.

Known limits of this slice: attestation `x5c` chains reject (no CA
trust store yet); magic-link delivery needs the operator's
`EMAIL_WEBHOOK_URL` (without it links are issued but not delivered, and
passkey signup cannot complete its inbox-proof step);
Production deploys from `.github/workflows/deploy-production.yml` (generated per-env wrangler config from
public repo variables, worker-build plumbing, `--var BUILD_SHA` wiring);
Worker secrets and the staging variable values are Operator-wired, and the
lane skips until they are.

### Catalogue mirror availability

The staging API can deploy without `HYPERDRIVE_ID_MB`. An unset or empty
variable omits the generated `MB_DB` Hyperdrive block and reports
`mirror: absent (no-enrichment mode)`. A nonempty variable must match the
mirror ID pinned for both staging Workers. The app Hyperdrive cache-disabled
attestation, read-only schema gate and deployment-outcome records remain required.

`PgStore` checks binding presence once per request; absence is not a caught
connection error. Empty app library pages and empty member collections return
before any mirror connection, whether or not the binding is configured.

- `/v1/library` and its `/api/library` alias return the same app-backed rows
  without enrichment when the binding is absent. Stored MBIDs, full recording
  arrays, legacy playback IDs and distinct `occurrence_key` values are preserved;
  mirror title/artist/duration/position fields remain null. Existing own-origin
  art-path derivation is unchanged; this does not add an art cache.
- Nonempty member `/v1/tracks`, `/v1/releases`, `/v1/artists` and release
  detail return the existing opaque 503 `service_unavailable` envelope without
  connecting when the mirror is absent. Internally this logs
  `api.db.mirror_unconfigured`, never configuration values.
- A configured mirror that fails to connect or execute a statement is still a
  store error, not no-enrichment mode. Existing `api.db.connect_failed.mirror_*`
  and statement-failure diagnostics remain opaque. Library store errors remain
  generic 500s; entity store errors use the opaque 503 envelope.

Regression coverage is in `tests/catalogue_store_postgres.rs` (real production
store reads with disposable app rows and injected mirror acquisition), the
handler tests in `src/handlers.rs`. CI runs these on GitHub Actions; no local
full-suite transcript substitutes for exact-head Actions evidence.

This follows [Clean-room, YouTube and MetaBrainz guardrails](../../docs/guardrails.md):
CC0 core only, no NC enrichment, no new art caching, and no YouTube playback or
clean-room UI changes. The M1 contract remains additive and unchanged.

### Session refresh retries without a stale-cookie grace period

An empty body or `{}` on `POST /v1/session/refresh` keeps the strict one-shot contract:
commit the conditional counter advance, then send `Set-Cookie`. A stale
cookie is never accepted for ordinary authentication or unbound refresh.
Clients needing lost-response recovery must send the body-independent header
`Content-Type: application/vnd.nntune.session-refresh-bound+json` and JSON
`{"retry_key":"<unpadded base64url of 32 cryptographically random bytes>"}`.
The same exact `Origin` and signed session cookie are still required. The HTTP
transport rejects a retry key without this marker, and rejects marked requests
with missing, empty, truncated or malformed JSON before any session mutation.
Thus a lengthless upload abort hidden by the runtime as empty EOF cannot
silently downgrade a marked operation to an unbound empty-body refresh.

- Generate a **new 256-bit random secret before each logical refresh** and
  retain it privately for that operation. Never derive it from the cookie,
  user id, timestamps, or a public request id. Never log it, put it in URLs,
  or persist it to localStorage. The server checks encoding/length, not
  randomness: clients must use a CSPRNG (e.g. `crypto.getRandomValues`).
- On a lost response or retryable 5xx, retry with the **same** secret and
  predecessor cookie. The server atomically binds a digest of both to the
  rotation. The original cookie alone, or a different secret, cannot recover.
  Ordinary endpoints still reject the old cookie immediately.
- Recovery only reissues the immediate successor; it never rotates again,
  extends expiry, resets authentication age, or reopens a revoked session.
  The window is **strictly less than 120 seconds** from the first serialized
  PostgreSQL receipt claim (`refresh_claimed_at`) and is never renewed by retry.
  Signed-token issuance (`refresh_issued_at`) retains the validated Worker
  candidate's clock; it is not replaced by the database clock. This separates
  receipt age from token structure under cross-system clock skew. The adapter
  validates candidate and returned token structure before committing.
  PostgreSQL locks the row before sampling its fresh claim clock, then rechecks
  both token expiries and the receipt deadline in that transaction; time spent
  waiting for that lock counts against the existing recovery window. The predecessor must also still
  pass its signed-token lifetime checks. Another rotation, logout,
  revoke-all, reauthentication, or account deletion closes recovery.
- **Cross-tab single-flight is mandatory for cookie clients.** Serialize all
  session-cookie mutations across every tab/window sharing the cookie jar,
  including bound/unbound refresh, sign-in, logout, and reauthentication.
  Hold one same-origin Web Lock (or equivalent shared coordinator) for the
  entire logical operation, including delivery of response headers and all
  retries. No hedged or overlapping live requests: a delayed duplicate's
  `Set-Cookie` can otherwise overwrite a newer generation. This protocol
  does not make same-name browser cookies generation-safe.
- Retry only after the previous HTTP attempt has fully settled and cannot
  deliver further cookie-mutating headers. A timeout or `AbortController.abort()`
  alone is **not** proof of that boundary. If the transport cannot establish
  settlement, do not start another cookie mutation; retain the operation's
  recovery state and fail closed until it can. All contexts must use the
  coordinator; one tab's in-memory mutex is not sufficient.
- After success **and settlement of every outstanding attempt**, discard the
  secret and release the coordinator before starting the next logical
  operation. After the window or either token's expiry, require a new sign-in
  under that same coordinator; never accept a stale cookie. If the browser
  already installed the successor cookie before reporting a network failure,
  a settled retry can perform another ordinary authenticated rotation; it
  cannot recover a different session or bypass revocation.
- Success stays `200 {"ok":true}` with the secure HttpOnly cookie; secrets
  and digests never appear in response bodies or audit fields. All reads
  and writes use the current server-side row. Only the digest, original token
  issuance and original database claim timestamp are stored, in one bounded
  receipt slot per session.

Apply app migrations `0024_session_refresh_retry.sql` and
`0025_session_refresh_claim_clock.sql` **before** deploying this Worker.
Existing receipts without a claim clock cannot recover; no history is backfilled.
The staging deployment fails closed unless its read-only schema gate verifies,
on the actual database identified by the deployed Hyperdrive origin, that the
`schema_migrations` tracking rows (written by `apply_migration.py` on every
apply) match `migrations/manifest.toml` by file name and sha256, with
pre-merge renames recognised through each entry's `renamed_from` history. It
reuses the existing staging migrator secret, checks private target identity,
and never applies a migration. The gate also requires that no other
non-system `schema_migrations` relation exists (including indexes,
partitioned indexes and composite relations), so any role search path that
resolves the name resolves the checked public table. Disposable
PostgreSQL CI executes this exact catalog query against positive, shadow and
system/temp-exception fixtures; inverted-exclusion and omitted-kind mutants
must fail verdict assertions, not just SQL-source checks.
The direct schema connection requires `sslmode=verify-full` (also the default
when omitted); `require` and weaker modes reject before connecting. The staging
job installs/checks the system CA bundle, passed explicitly as `PGSSLROOTCERT`,
so both the certificate chain and database hostname are verified. Existing
secret URLs with `sslmode=require` need an authorized configuration update;
this code does not read or rewrite the deployed secret.
Missing configuration, target mismatch, query failure or absent schema prevents
both deployment and a positive deployment marker. Applying staging migrations
remains the authorized database executor's action, not an implicit CI operation.
Unsupported/unmigrated runtime storage fails closed with 5xx, never an
unbound recovery. No current web caller automatically opts into this
protocol; adoption requires both the per-operation secret and the shared
single-flight coordinator above. Do not opt in while older tabs or clients
can still write this cookie without participating in that coordinator.
The security decision is deliberate: no blanket previous-token allowance,
no weakened replay tests, and no recovery from possession of a stale
cookie alone. Stealing both the predecessor cookie and its separately
retained retry secret allows recovery inside the bounded window; protect
both as credentials.

### Retired user-provider surface

`/v1/vault`, `/v1/vault/test` and `/v1/vault/test-connection` are no longer
routes, including on `OPTIONS`. They return the ordinary unknown-route 404;
no handler accepts, tests, saves or returns user Usenet credentials, and no
user `providers` row is minted. There is no compatibility stub.

Envelope encryption (`vault.rs`, `field_envelope.rs`), version-pinned KEK
selection and the KEK rewrap job (`rotation.rs`) remain for encrypted rows
and backend account-pool reuse. Existing account-admission and signup-reaper
protections for legacy rows remain until the separate forward purge migration.
This API change does not purge or migrate user credential data.

### Magic-link delivery after the response

After admission and token storage, registration/magic-start hand one mail send
to the Worker's `waitUntil` and answer without waiting for it, so mail delivery
does not lengthen the reply. The send runs for at most five seconds. Expiry
cancels the send future; the Worker mailer attaches an AbortSignal and aborts
its fetch when that future is dropped. Delivery errors and timeouts remain
ignored, with the same generic public envelope and no retry, replacement token,
or refund of the per-IP/global/per-address admission slots. A timeout does not
revoke the issued token: abort cannot retract a request already accepted by the
provider. Synthetic staging-code capture still happens before the reply.

This bounds only the admitted send, not preceding storage operations, which
still run before the reply, and is not a delivery guarantee. Native pending-mail
tests prove cancellation of the Rust future; wasm compilation alone does not
prove runtime fetch abort.

### Staging-only test-code seam (not part of the production surface)

Shipped by the staging-seam build slice — this note records guardrails
only, not implementation work. The normative security note is
`docs/security/threat-model.md` §14 (see also row 1 of
`docs/m1-exit-traceability.md`). No route, auth, migration, or credential
behavior changes here.

- **Seam path:** `POST /api/test-codes` (`QA_TEST_CODES_PATH`, served by
  `qa_test_codes` in `src/handlers.rs`). The E2E pins the same path as
  `testCodes` in `e2e/helpers/contract.ts` — a rename must change both
  sides together — and reads it via `retrieveStagedSignupCode` in
  `e2e/helpers/accounts.ts`. The path is deliberately absent from
  `is_known_path` (`src/handlers.rs`), so unlike every row above it has
  no `OPTIONS` 204 arm and is not enumerable from production.
- **`example.test`-only scope:** only a well-formed synthetic mailbox
  passes `is_example_test_mailbox` (`src/handlers.rs`: exactly one `@`,
  reserved `example.test` domain matched case-insensitively; subdomains
  and suffix lookalikes do not match). The E2E mints such mailboxes with
  `uniqueTestEmail` (`e2e/helpers/contract.ts`, used from
  `e2e/helpers/accounts.ts`). Any other address answers the
  indistinguishable unknown-route 404.
- **Never mints:** `qa_test_codes` (`src/handlers.rs`) is read-only — it
  creates no users, challenges, or magic rows — and returns the captured
  issuance as `{"magic_token": ...}` only while unexpired, else 404. The
  E2E side (`retrieveStagedSignupCode` in `e2e/helpers/accounts.ts`)
  requires a nonblank `magic_token` and never fabricates a code.
- **Capture-side gate:** magic issuance stores the raw token in the
  migration 0018 outbox (`qa_issued_codes`) only when `QA_CODE_SEAM` is
  armed and the recipient is an `example.test` mailbox
  (`src/handlers.rs`) — the deliberate narrow exception to the §4
  "plaintext token never stored" invariant; see
  `docs/security/threat-model.md` §14.
- **Gating:** armed ONLY by the explicit staging flag
  (`Config::qa_code_seam` via `with_qa_code_seam` in `src/handlers.rs`,
  wired from `QA_CODE_SEAM` in `src/worker_entry.rs`) plus the staged
  bearer (`Config::qa_auth_token` via `with_qa_auth_token`, compared
  constant-time by `qa_bearer_ok` in `src/handlers.rs` against the
  `Authorization: Bearer <QA_AUTH_TOKEN>` header). Flag off or bearer
  unstaged serves the seam path as the plain unknown-route 404; a wrong
  bearer is a names-only 401. Production never sets the flag or stages
  the bearer, proven by the `qa_seam_absent_without_the_staging_flag`
  gate test (`src/handlers.rs`). The E2E returns null without
  `QA_AUTH_TOKEN` and treats the seam as required infrastructure once it
  is set (`e2e/helpers/accounts.ts`).
- **Mint seam:** `POST /api/test-accounts` (`QA_TEST_ACCOUNTS_PATH`,
  served by `qa_test_accounts` in `src/handlers.rs`; read by
  `tryMintTestAccount` in `e2e/helpers/accounts.ts`) runs the same flag,
  bearer and `example.test` gates in the same order, then creates a new
  user plus a stored session row and returns `{"email", "session"}` with
  201. `session` is the `__Host-nntune-session` cookie value; the API
  authenticates sessions by cookie only. No passkey, vault or magic row is
  created. Only the default plan is minted (`plan` absent or `"free"`);
  any other plan, and an address that already has an account, is a fixed
  422 `validation_failed` (no route enforces plan caps yet, so a capped
  account is never faked). Every mint is audited as `qa.test_account_mint`.

This crate remains standalone (excluded from the root workspace), so use
`--manifest-path workers/api/Cargo.toml` for its checks.

## Security contract (threat-model §3–§4)

- **Envelope encryption:** per-user random 256-bit DEK, wrapped by the KEK
  (Cloudflare Worker secret, versioned). AES-256-GCM, random 96-bit nonces,
  AAD binds `user_id` (+ KEK version for the wrap). Row-swap between users
  fails to decrypt. Rotation via `rewrap_dek` without touching ciphertext.
  (Sources: `workers/api/src/vault.rs` — `encrypt_vault`, `decrypt_vault`,
  `dek_aad`/`payload_aad`, `rewrap_dek`; KEK from `VAULT_KEK_BASE64` +
  `VAULT_KEK_VERSION` (legacy) or `VAULT_KEK_V<N>` + `VAULT_KEK_CURRENT`
  (versioned) in `workers/api/src/worker_entry.rs`; marker/index in
  `migrations/0015_kek_rotation.sql`, design `docs/security/kek-rotation.md` §1–§2.)
- **Ingest caller grants:** `ingest_grant::issue_at` mints the
  `ingest:write` bearer that every `/v1/ingest/*` route requires, for the
  authenticated session user only. The lifetime clamps to 900 s and the
  signing key is the `INGEST_CALLER_SECRET` Worker secret, which must hold
  the same value (≥32 bytes) on the api and ingest Workers. A short or
  absent secret, or a user id ingest would reject, mints nothing. Both
  crates pin `fixtures/ingest-caller-grant/vectors.json`. No api route
  calls ingest yet.
- **Never logged, never returned:** user-provider routes are absent. Audit
  events carry ids/results only; no credential material is returned or logged.
- **Sessions:** `__Host-nntune-session` (`__Host-` prefix: `Path=/` via the
  pinned `COOKIE_PATH` constant, `Secure`, no `Domain=` by construction);
  `HttpOnly; SameSite=Lax`; `Max-Age` clamped to `MAX_SESSION_SECS`, and the
  immutable `created_at` caps the lifetime at one day even across refreshes.
  Logout is POST-only: `logout_session_atomically` (`/v1/session/logout`)
  revokes the one verified row, and `logout_everywhere_atomically`
  (`/v1/session/revoke-all`) revokes every row for the verified token's user
  — both authenticate via `verify_stored_session` first, then require the
  committed conditional `SessionRevokeStore` UPDATE (owner-bound,
  transition-counted; zero rows fail closed with `Invalid`, store failures
  surface `Storage` with the verified user so the handler returns a
  retryable 5xx without clearing the cookie). The pure
  `revoke_session` / `revoke_all_sessions` helpers only prepare snapshots;
  they revoke nothing server-side. Secret rotation runs a
  bounded dual-accept window — see `docs/security/session-secret-rotation.md`
  (`SessionKeys::rotation` verifies through `verify_stored_session` and
  re-signs with the primary; verify-only previous secret,
  `created_at`-bounded window, single-secret steady state; keys under 32
  bytes fail closed). `verify_session`
  checks only signatures/time and is not request authentication. Require
  `verify_stored_session` against the current `sessions` row on every
  request: owner, expiry, counter and revocation must match. Refresh must
  conditionally update the matching row/counter and commit before sending
  the cookie; a superseded cookie then fails. Native REST credential issuance
  and revocation require a 600-second freshness window on the immutable
  authentication time (`created_at`, never `issued_at`); stale sessions receive
  `reauth_required` (401).
  `POST /v1/session/reauthenticate/start` authenticates the existing cookie
  with exact-Origin CSRF protection and stores a `reauth` passkey challenge
  bound to that session's user. `/finish` requires the same active session,
  that same-user challenge, and a verified assertion from a credential owned
  by that user. It consumes the challenge and advances the credential counter,
  then uses `reauthenticate_session` with the verified credential user id.
  The store conditionally revokes exactly the old row and inserts the new row
  in one transaction; zero-row claims, conflicts, insert errors, and commit
  errors return without a replacement cookie. The cookie is emitted only
  after commit. `login_finish` and `magic_finish` remain ordinary sign-in and
  issue independent sessions without revoking existing rows.
- **Hyperdrive query caching:** the `HYPERDRIVE` binding MUST point to a
  Hyperdrive config with query caching disabled (`--caching-disabled`).
  Session, credential, user and challenge reads are plain
  parameterized `SELECT`s; Hyperdrive caches such reads by default
  (`max_age` 60s + 15s `stale_while_revalidate`, never invalidated by
  writes) and names sessions/authentication as the case needing a
  separate cache-disabled config. With caching on, `logout`/`revoke-all`
  (`UPDATE sessions SET revoked = TRUE`) is invisible for up to ~75s, a
  refreshed cookie fails against the cached `rotation_counter`, a second
  hardware-key login fails the conditional `sign_count` advance on stale
  data, and a repeated `register/start` can see a cached user miss. Writes
  (`INSERT/UPDATE/DELETE ... RETURNING`, including rate-limit slots and
  test-connection leases) are never cached. Deploy gate:
  `./check_hyperdrive_cache.sh --config-id <id>` asserts
  `caching.disabled == true` (see `wrangler.toml.example`). The gate
  fails closed without Cloudflare credentials (exit 3); `--allow-skip`
  is only for secret-less CI and MUST NOT be used in real deploys.
  Runtime attestation: the Worker refuses to serve traffic (generic 500,
  same as any misconfiguration) unless `HYPERDRIVE_CACHING_DISABLED=1`
  is set for that env — set it only after the gate passes for that
  Hyperdrive config.
- **Magic links:** 256-bit random tokens, SHA-256 hash at rest, 15-minute
  expiry. HTTP callers must use `consume_magic_link_atomically`, not the
  pure record-preparation helper. Magic links, passkey challenges and
  invites use `SingleUseStore`: one parameterized conditional UPDATE,
  requiring exactly one returned row and a committed transaction before
  any session/signup response. Zero rows, multiple rows and store errors
  fail closed. Never SELECT then unconditionally persist a used flag.
  All failures return one generic message (no user-enumeration oracle).
- **Abuse budgets:** passkey starts, magic-link issuance and test-connection
  attempts reserve fixed slot rows through an atomic `INSERT .. ON CONFLICT`
  before side effects; magic-link and registration inbox-proof sends share
  one per-email window. Every auth start (register, login, magic) reserves
  per-IP slots — the 30/hour budget plus the configured short-window burst
  as one all-or-none pair (`auth.start_ip` + `auth.start_ip_burst`, defaults
  30/hour + 10/60s), keyed on the client /64 for IPv6 and the full
  address for IPv4 — before any user/challenge row or mail (no
  global slot at start, so exhaustion cannot block challenge issuance),
  and every mail send reserves a per-IP (30/hour) plus global (100/5 min)
  issuance slot in front of the per-email window — distinct-email loops
  stop with a fixed email-independent `429` carrying the standard
  `rate_limited` error envelope
  (`{"code":"rate_limited","message":"too many requests","retryable":true}`,
  plus `Retry-After`) on `register/start` (never an email-derived
  stand-in, which would oracle taken vs fresh across the denial boundary)
  and with unchanged response shapes on login/magic starts, while
  victim-list email-bombing stops with no further mail. Exhausted budgets fast-fail with one `SELECT count(*)`
  before the slot loop, so denial costs O(1) statements, not one upsert per
  slot. `register_start` also reaps never-completed signups older than
  24 h only when they have no credential, vault, session, unexpired magic
  link, or unexpired registration challenge. Enrollment also holds a parent
  user lock before claiming proofs; the reaper skips locked parents even
  after those proofs expire and rechecks eligibility on a fresh snapshot
  before deletion. Later cleanup retries skipped users and expired
  challenges. Issuing a magic link
   prunes that user's expired magic rows, so live accounts stay bounded. Passkey finishes
  reserve 100 lookups per client prefix
  BEFORE any DB read plus 10 attempts per challenge before verification
  (and magic finishes 10 per client prefix, after the exact-Origin pin) per
  5-minute window, so rotating unknown challenge ids cannot fund unbounded
  Pg reads and forged assertions cannot burn unlimited CPU on one
  challenge; legitimate single attempts and typo retries are unaffected.
  Unknown login emails use a keyed stand-in scope, expired challenges are
  pruned, and login options omit `allow_credentials` to avoid leaking
  variable-length credential IDs. (Sources: `workers/api/src/handlers.rs` —
  `admit_auth_start`, `send_magic_link_if_allowed`, `rate_limit_ip_key`,
  `throttled` (429 `rate_limited` envelope), `RATE_LIMIT_EXHAUSTED_SQL`,
  finish-budget consts; `workers/api/src/rate_limit.rs` defaults +
  `RateLimitConfig::from_vars`; atomic claim/pair in
  `workers/api/src/worker_entry.rs` (`claim_rate_limit_slot`,
  `reserve_rate_limit_pair`); tables in
  `migrations/0005_atomic_rate_limits_and_leases.sql`.)
- **Passkeys:** RP ID equals the exact origin host (cross-subdomain RP
  suffixes are intentionally unsupported). Configuration must be a canonical
  serialized origin: https, or http with the host exactly `localhost`,
  `127.0.0.1` or `::1` for development, no userinfo/path/query/fragment.
  The handlers first verify WebAuthn signatures (attestation
  `none`/packed-self, assertion ES256/EdDSA, RP-hash and exact
  origin/challenge pinning, monotonic `sign_count` clone detection), then
  atomically consume the five-minute challenge through
  `consume_challenge_atomically`, and only then authenticate/create the
  session. A failed verification never consumes a challenge. RP policy:
  **user verification
  is required** (authenticatorData UV flag, plus `userVerification:
  "required"` requested by the web client) because the passkey is the only
  primary factor and login is usernameless; a presence-only tap never
  authenticates, and authenticators without PIN/biometric are refused.
  The enrollment `sign_count` in a (unauthenticated) `none` attestation is
  never stored: new credentials start at 0 and the first signed assertion
  sets the baseline. Backup-eligibility (BE/BS) bits are not recorded:
  nothing branches on synced-vs-device-bound credentials yet.
- **Audit `source_ip`:** taken from `cf-connecting-ip` only if it parses as
  one IP literal (stored in canonical form); anything else, or a missing
  header, becomes `unknown` (`vault::sanitize_source_ip`, applied at
  capture and again in `audit_event`), so audit rows and rate-limit keys
  never carry control characters or markup.
- **Dependencies:** `Cargo.lock` is committed. CI builds and tests with
  `--locked`, and the Wrangler build command passes `--locked` through
  `worker-build`, so deploys resolve the audited dependency set; crypto
  crates stay caret ranges in `Cargo.toml` and move only via a reviewed
  lockfile change (Dependabot).
- **Library (genres/playlists):** missing caller is 401 before any
  existence check; callers see own + public rows only, invisible ids are
  404 (no oracle), visible-but-foreign mutations are 403. Responses carry
  only the opaque `public_id` as `id` — internal ids and `owner_user_id`
  never serialize. All SQL is parameterized with the owner bound in WHERE;
  SELECT lists exclude the owner column (mutation lookups return only an
  `is_owner` boolean). Lists are keyset pages (`ORDER BY public_id COLLATE
  "C" DESC LIMIT $2` with an opaque cursor over the public id, LIMIT clamped
  to `MAX_PAGE_SIZE`, first page with a NULL cursor). Order is by the opaque
  id, not newest-first: a new row sorts by its id and may land on any page.
  The cursor is compared directly with the ordering key, so a deleted or
  newly private boundary row cannot truncate later pages; an above-max cursor
  replays from the top in both the in-memory pager and the SQL (harmless —
  every row is still visibility-filtered). Playlist lists
  omit `items`, which single reads return. UPDATE/DELETE affecting 0 rows
  maps to 404 — the owner predicate already makes cross-owner writes
  inexpressible.
- **Per-play stream ledger (`stream_play_ledger`, not the ADR daily
  `usage_ledger`):** one row per billed play window. Stream plays derive a
  deterministic `play:{user}:{track}:{play}` key (same derivation as the
  stream worker; 128/512/512-byte field limits). Both derivation helpers
  reject empty fields or anything outside ASCII `[A-Za-z0-9_-]`, without
  rewriting identities; colons are structural delimiters only. Accepted keys
  therefore match the persisted ledger alphabet. Non-play windows use a fresh
  128-bit key minted once and reused across retries. The
  insert is fenced `ON CONFLICT DO NOTHING` through the play owner's
  `users` row (`FOR SHARE`, ADR 0002 rule 3), so a play finalized behind
  the account-deletion marker inserts nothing — then the Worker selects
  the stored row, probes the fence, and classifies exact redelivery
  (`Duplicate`) vs changed payload (`Conflict`, flagged never converged)
  vs fenced refusal (`AccountDeleting`, typed 409 `account_deleting`).
  A stored row decides without the probe, so healthy duplicates never read
  as deleting. Stream seconds must
  equal `ceil(bytes / 48_000)` — the stream worker's nominal rate — or the
  row is rejected; `period_month` derives from `recorded_at`, and monthly
  usage is `SUM` over (`user_id`, `period_month`). All SQL is parameterized;
  errors stay generic and never echo handles.
- **SSRF guard:** provider hosts are hostile input. Shape check (never a
  URL), resolve ALL DNS records, reject loopback/link-local/private/
  unique-local/multicast/reserved (v4+v6); literal IPs checked directly.
  IPv6 is limited to native global unicast minus transition/special-use
  space: NAT64, mapped/translated IPv4, 6to4, Teredo, site-local, discard,
  ORCHID and documentation ranges are rejected conservatively.
  `validate` checks every DNS answer, rejects if any is forbidden, and
  returns at most four vetted addresses in a `ValidatedTarget`. Revalidate
  at every dial/fetch and pin the transport to that address set without
  another DNS lookup; retain the original hostname for TLS SNI/certificate
  checks and HTTP Host. Save-time validation is not a fetch authorization.
  This worker performs no indexer fetches; indexer URLs are validated at
  save/test time only (`IndexerConfig::validate`). Saved indexer URLs are
  refused with `VaultError::Invalid` when the shape is wrong: a non-`https`
  scheme (`vault.rs:230-232`), parsed userinfo (`vault.rs:229-231`), raw
  whitespace or backslash (`vault.rs:233-235`), a non-literal `https://`
  scheme prefix (`vault.rs:236-249`), an empty authority or a raw `@` in
  it — including empty `@host`/`:@host` and obfuscated shapes
  (`https:/@host`, tab/newline splits, backslashes, extra slashes) that
  the parser would strip or normalize (`vault.rs:251-256`), an explicit
  non-443 port (`vault.rs:261-265`), or any fragment (`vault.rs:273`).
  Indexer fetches must
  forbid redirects (`INDEXER_ALLOW_REDIRECTS = false`, threat-model
  F-INGEST-01). No live indexer fetch transport exists yet;
  `workers/ingest/src/indexer_fetch.rs` is a test-only policy model whose
  3-hop redirect following is an unresolved discrepancy (see
  `workers/ingest/README.md`). Test-connection attempts atomically
  reserve shared-store rate slots, acquire one of two per-user expiring
  leases. Each handler-time DNS resolution has one 5-second lifetime covering
  both A and AAAA response headers and JSON bodies, not 5 seconds per family
  or per phase. Expiry drops pending resolver work, aborts the Worker fetch/body
  with its AbortSignal, discards partial answers, and fails closed before any
  socket dial. Caller cancellation also aborts pending DoH work. Fast literal
  and dual-family results retain the same all-address validation. This DNS
  budget applies to save/test validation (provider and indexer), separately
  per host; it is not an overall HTTP-request deadline. After successful DNS
  validation, the unchanged socket budgets dial at most four addresses with a
  5-second per-address timeout and stop the socket attempts at 15 seconds.
  (Sources:
  `workers/api/src/vault.rs` — `host_shape_ok`, `ip_is_forbidden` (from
  `crates/nntune-ssrf-guard`),
  `resolve_public_target`, `ProviderConfig::validate`,
  `authorize_pool_dial`, `ALLOWED_NNTP_PORTS`, `MAX_DIAL_ADDRESSES`,
  `RESOLUTION_TIMEOUT_MS`, `DIAL_TIMEOUT_MS`/`TOTAL_TIMEOUT_MS`, `MAX_TEST_CONCURRENCY`,
  `INDEXER_ALLOW_REDIRECTS`; pinned dial in
  `workers/api/src/worker_entry.rs` (`SocketDialer::probe`, `probe_one`);
  slots/leases in `workers/api/src/handlers.rs` (`vault_test_connection`)
  and `workers/api/src/worker_entry.rs`
  (`reserve_rate_limit_pair`, `acquire_test_connection_lease`); tables in
  `migrations/0005_atomic_rate_limits_and_leases.sql`.)

## Test

Run these commands from the repository root:

```sh
cargo test --locked --manifest-path workers/api/Cargo.toml --all-targets
cargo clippy --locked --manifest-path workers/api/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path workers/api/Cargo.toml -- --check
cargo check --locked --manifest-path workers/api/Cargo.toml --target wasm32-unknown-unknown
bash workers/api/check_hyperdrive_cache.sh --self-test
```

These commands mirror the `api` job. `fmt` resolves no dependencies.
[CI workflow](../../.github/workflows/ci.yml)

Fixtures use synthetic credentials only (`news.example.com`, `203.0.113.7`).

## Track lyrics

`GET /v1/tracks/{track_id}/lyrics` accepts a private publication UUID or a
catalogue recording MBID. Use a session or an `ntk_` bearer with `library:read`.
[OpenAPI contract](openapi.yaml) · [Operator runbook](../../docs/ops.md#lrclib-lyrics-takedown)
