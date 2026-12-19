# Account export format, version 1

`POST /v1/me/export` (`workers/api/src/export_archive.rs`) builds this archive
for the signed-in member. `scripts/account_export.py` is the offline reference
serializer for the same format, with its own tests.

## What is collected

The Worker reads one consistent snapshot of what the server holds for the
member and nothing else: the account row, sign-in methods (credential id, time
and counter, never key material), liked songs and releases, listening events,
saved settings, taste exclusions, the member's saved albums, followed artists
and saved playlists, hidden songs and artists, and the other taste signals
(dislike, hide, ban, snooze). Everything else is `not_collected`. Never included are secrets,
session tokens, other members' records, audio, cover art or locations,
operational records and provider or webhook bodies.

## Archive

`account.json` holds `schema_version: 1`, `generated_at`, `account` and one
section per key below, each `{ "status": "collected" | "not_collected", "rows": [...] }`.
`collected` with no rows is an empty source; `not_collected` always has no
rows. Times are ISO 8601 UTC with six fractional digits and `Z`.

| Key | Status in the Worker | Row fields |
| --- | --- | --- |
| `account` (single object) | always | id, email, created_at, deleting_at |
| `sign_in_methods` | collected | cred_id, registered_at, sign_count |
| `likes` | collected | kind, target_id, added_at; release_mbid and place when the member saved the song from one edition |
| `listening_history` | collected | track_id, event, recorded_at, playback_id |
| `settings` | collected | the `GET /v1/me/settings` fields (one row) |
| `taste_exclusions` | collected | kind, target_id, created_at |
| `saved_library` | collected | kind, item_id, title, subtitle, art_path, track_ids, saved_at, pinned_at; the member's own playlists are rows of kind `playlist` (description as subtitle, no cover or folder) |
| `hidden` | collected | kind, mbid, title, artist, created_at |
| `taste_signals` | collected | kind, target_id, signal, snooze_until, created_at, updated_at |
| `sessions`, `app_keys`, `libraries`, `legacy_library`, `playlists`, `genres`, `usage_totals`, `billing_accounts`, `subscriptions`, `invoices`, `billing_operations`, `deletion_state`, `security_activity`, `legacy_provider_vault`, `listenbrainz_links`, `follows` | not_collected | none |

`likes`, `settings`, `taste_exclusions`, `saved_library`, `hidden` and `taste_signals` exist only in the Worker's format;
the offline reference does not model them, and its playlist files and its
track-metadata columns do not apply here because the server holds only
opaque track ids.

The ZIP holds `README.txt`, `account.json`, `library.csv` (likes) and
`listening_history.csv`. Members sort by name, use STORE, a fixed 1980
timestamp, Unix mode 0600, and no extra fields or comment, so the same data and
generation time give identical bytes. CSV is UTF-8 with CRLF endings and
standard quoting; a cell whose first non-whitespace character is `=`, `+`,
`-` or `@` gets an apostrophe prefix, and control characters other than quoted
CR and LF are escaped as `\uXXXX`. JSON keeps the exact text.

## Limits

An export over 25,000 rows in total (each saved item counts once plus once per track id it holds), or over 16 MiB of content, fails whole
with 413; it is never cut short. The caps keep the whole archive inside the
Worker's memory, because it is built in one piece. ZIP64 is not used. The route
needs a cookie session and the exact Origin, answers `Cache-Control: no-store`,
and allows 3 exports per hour per member. It asks for no fresh sign-in: the same
session already reads the member's likes and listening history.

The [clean-room, YouTube and MetaBrainz guardrails](guardrails.md) apply: no
catalogue content beyond the identity the member's own rows already carry.
