# nntune-test-music-source

In-process stub of the generic music-source API (wire contract v2, shared
with the `nntune-music-source` client) for the missing-track request
pipeline tests. No network listener, no new dependencies, injected clock.

- `GET /v1/match?isrc=` / `?upc=` / `?artist=&title=` (optional `limit`,
  1 to 50, default 10) returns `{items:[{track_id, isrc, upc, title,
  version, artists:[{name}], album:{id, title}, disc_number, track_number,
  duration}]}`, with `duration` in whole seconds.
- `POST /v1/jobs` `{type: track|album, id, quality?, callback_url?}`
  returns 202 and the job object. Unknown fields and qualities other than
  27 (the default), 7, 6 or 5 are refused with 400. There is no
  idempotency key: every start opens a new job. At the per-key cap
  (`concurrency_cap`, default 1) it returns 429 `jobs_in_flight_limit`
  with `Retry-After`.
- `GET /v1/jobs/{id}` returns `{id, type, catalog_id, quality, status,
  progress, tracks:[{track_id, disc_number, track_number, title, isrc,
  status, attempts, file, bytes, format_id, error}], assets}`. Status
  moves from queued to running to done (or failed, for `fail_source_ids`)
  as `now` passes the configured delays. Track files are named
  `<disc>-<track>.flac` (two digits each, `track-<n>.flac` for track 0 or
  a repeat); album jobs also store `cover.jpg`. Jobs are visible only to
  the key that created them.
- `GET /v1/jobs/{id}/files` returns `{job, status, expires_at, files:[{name,
  bytes, content_type, url}]}`, empty until the job is done. Every URL
  shares `expires_at` (`link_ttl_secs`, 1 to 900 s, default 900). A URL
  under the `https://` `base_url` serves the file with the owning key
  until `expires_at`; from then on, or with a bad signature, it returns
  403.
- When a job with a `callback_url` reaches `done` or `failed`,
  `take_callbacks(now)` yields one callback whose body is the job object,
  with `X-Music-Source-Timestamp` and `X-Music-Source-Signature:
  sha256=hex(HMAC-SHA256(key, "<ts>.<body>"))` (`callback_signature`).
  The client does not use callbacks; it polls.
- Every route needs `Authorization: Bearer <key>` (401 otherwise).
  `seen()` records each request for assertions.

The default catalogue is album `alb-1` (UPC `000000026123`, two tracks)
and the single `trk-3`, which has only an ISRC. Each track's `flac` is an
original synthesized ~2 s sine tone tagged with ISRC, BARCODE, TITLE,
ARTIST, ALBUM, DISCNUMBER and TRACKNUMBER. No audio file is committed and
all identifiers are synthetic.
