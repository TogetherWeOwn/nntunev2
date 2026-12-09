# Subsonic client smoke procedure (DSub / Symfonium / Feishin)

Production serves the Subsonic API at `https://nntune.com/rest` once
`PRODUCTION_SUBSONIC_ENABLED` is `true` ([Subsonic on production](ops.md#subsonic-on-production)).
All three clients speak the same surface; the table below is the acceptance
checklist.

## Setup (all clients)

- Server URL: `https://nntune.com`. Clients append `/rest/...` themselves.
- Auth: per-client `apiKey` **without** `u`, `p`, `t` or `s`, or opt-in
  token auth with generated non-PII `u`, `t` and `s`. Never enter an account
  password or email. Plaintext `p=` and `p=enc:` must return error 42.
  Protocol version 1.16.1. Mint the key as described below.
- Use an owner or cohort account with private-listening access. Anyone else gets a
  private-listening refusal by design. A track with no published audio answers error 70.

## Credential lifecycle

The native, session-only `/v1/subsonic-credentials` collection supports:

- `POST`: a fresh session (the native 600-second privilege window) and exact
  Origin are required. The JSON body contains a non-empty `label` (trimmed,
  at most 64 bytes, no control characters) and optional `auth_mode`:
  `apikey` (default), `token` or `both`. The generated username and applicable
  API key/token secret are shown only in the successful 201 response, after
  the database transaction commits. Responses are private/no-store.
- `GET`: an ordinary session lists at most 100 metadata rows, active first.
  No username, API key, HMAC, token secret or encrypted envelope is listed.
- `DELETE /v1/subsonic-credentials/{id}`: fresh session plus exact Origin;
  owner-only, idempotent revocation. Foreign and unknown IDs return the
  same 404. Reissue by creating a new credential then revoking the old one;
  lost secrets cannot be recovered.

There is no web screen for it yet. Sign in at `https://nntune.com` (a session older
than ten minutes is refused, so sign in again first), open the browser console on
that origin and run the following. Copy `api_key` straight into the client.

```js
await fetch('/v1/subsonic-credentials', {method: 'POST', headers: {'content-type': 'application/json'},
  body: JSON.stringify({label: 'Symfonium'})}).then(r => r.json())
```

The per-owner active limit is 32, serialized in the same transaction as the
insert. Issuance rechecks the selected live session and account under lock.
Session-compromise recovery also revokes compatibility credentials; its
production transaction revokes sessions and compatibility keys together,
so a session read before recovery cannot mint a key after that commit.

`SUBSONIC_INDEX_PEPPER` is read only as a Worker secret, never an ordinary
var or the native REST pepper. Its format is the bounded versioned keyring
in `workers/api/src/subsonic_config.rs`. Missing or invalid configuration
refuses issuance with 503 without exposing secret details or taking other
native routes down. Token modes reuse the exact-version vault KEK set and
the row/field-bound v2 envelope. The deploy provisions the keyring
([Subsonic on production](ops.md#subsonic-on-production)).

An unauthenticated `ping` still returns a Subsonic error envelope, which is how
the deploy checks the route. The authenticated parser rejects duplicates
across query and form inputs and returns error 42 for `p=` and `p=enc:`
before loading the keyring or calling the credential store.

The mount requires private-listening entitlement. It lists the shared catalogue, the same
tracks browser play opens, whoever published them, with canonical NNTune track IDs and release
groups with fallback labels where metadata is absent. `getArtists`, `getIndexes`, `getArtist`,
`getAlbum`, `getAlbumList2`, `search3` and `getScanStatus` cover the whole playable catalogue and
page in the database, so a client's full library sync reaches every track, artist and album with
a playable track. Other browse routes (`getSong`, `getRandomSongs`, `getGenres`, `search2`,
`getStarred2`) still answer from the newest 1,024 tracks. No per-member admission is needed. Playback rechecks the credential and entitlement before using the shared
Stream binding, lease and FLAC meter. Same-track Range requests reuse the credential's live
lease. Verify seeks and track changes in Amperfy, Feishin and Symfonium in the authorized window.

Grants travel only through the private service binding. Shared ingest ledger
rows grant no compatibility access.

## Checklist

| # | Client | Steps | Expect |
|---|--------|-------|--------|
| 1 | DSub (Android) | Add server → test connection; browse Artists → album → song; play | `ping` ok, indexes render, `stream` plays |
| 2 | DSub | Search "Test"; star a song; open Starred | `search3` match, `star`/`getStarred2` round-trip |
| 3 | DSub | Attempt Download; inspect `getUser`; disconnect | `download` refuses with error 0, `downloadRole=false`; no offered offline playback |
| 4 | Symfonium (Android) | Add Subsonic provider; sync library | `getArtists`/`getAlbumList2` paginate, art via `getCoverArt` |
| 5 | Symfonium | Create playlist, add song, reorder | `createPlaylist`/`updatePlaylist`/`getPlaylist` |
| 6 | Symfonium | Play queue persist across restart | `savePlayQueue`/`getPlayQueue` |
| 7 | Feishin (desktop) | Add server; full library scan | `getArtists`, `getAlbum`, `getSong` shapes accepted |
| 8 | Feishin | Scrobble a play; rate 5 stars | `scrobble`, `setRating` ok |
| 9 | All | Open an unsupported op path (`getVideos`) | Graceful "not supported" (error 0), no crash |
| 10 | All | Wrong API key | Clean auth failure (error 44), no retry storm |
| 11 | All | Send `p=` or `p=enc:` (GET and POST) | Error 42, even with another valid credential; no secret in any log sink |
| 12 | All | Play a non-member track or a track without a curated NNTP source | Error 70; no source contact or video fallback |
| 13 | All | Request `maxBitRate`, `format` or `timeOffset` on a playable member track | Launch FLAC bytes unchanged; private/no-store, no attachment disposition |
| 14 | All | Start playback on a second credential/device while the first is active | One concurrent stream; shared lease enforcement, not a `c=`-based bypass |
| 15 | All | Start playback without entitlement or after reaching the hour cap | Refused through the shared playback gate; no grant or source contact |
| 16 | All | Play an entitled member track, then inspect the shared play/hour ledger | Delivered audio is metered by the native path; a client scrobble is not metering evidence |

## Quick HTTP probes (pre-client sanity)

```bash
BASE=https://nntune.com
curl --connect-timeout 5 --max-time 15 "$BASE/rest/ping?v=1.16.1&c=smoke&f=json"                       # envelope, auth error
curl --connect-timeout 5 --max-time 15 "$BASE/rest/ping?apiKey=<key>&v=1.16.1&c=smoke&f=json"          # status ok
curl --connect-timeout 5 --max-time 15 "$BASE/rest/search3?apiKey=<key>&v=1.16.1&c=smoke&f=json&query=<title>"
curl --connect-timeout 5 --max-time 15 "$BASE/rest/getAlbum?apiKey=<key>&v=1.16.1&c=smoke&f=json&id=<album-id>"
curl --connect-timeout 5 --max-time 60 -o "$(mktemp)" -w '%{http_code} %{content_type}\n' \
  "$BASE/rest/stream?apiKey=<key>&v=1.16.1&c=smoke&id=<song-id>"                                     # 200 audio/flac
```

An apiKey alone is valid; mixing it with `u`/`p`/`t`/`s` answers error 43.
Run the clients above after the probes pass and record the date and SHA here.
