# nntune-test-music-source

In-process stub of the generic music-source API (wire contract v1, shared
with the `nntune-music-source` client) for the missing-track request
pipeline tests. No network listener, no new dependencies, injected clock.

- `GET /v1/search?isrc=` / `?upc=` / `?artist=&title=` returns
  `{results:[{source_id, album_source_id, kind, isrc, upc, artist, title,
  album, disc_number, track_number, duration_ms}]}`.
- `POST /v1/jobs` `{kind: track|album, source_id, callback_url?}` returns
  202 and the job object. A repeated `Idempotency-Key` replays the same
  job. At the per-key cap (`concurrency_cap`, default 1) it returns 429
  `concurrency_limit` with `Retry-After`.
- `GET /v1/jobs/{job_id}` returns `{job_id, kind, source_id, status, error?,
  files:[{file_id, isrc, upc, disc_number, track_number, duration_ms,
  bytes, sha256}]}`. Status moves from queued to running to completed (or
  failed, for `fail_source_ids`) as `now` passes the configured delays.
  Jobs are visible only to the key that created them.
- `POST /v1/jobs/{job_id}/files/{file_id}/link` returns `{url, expires_at}`
  (`link_ttl_secs`, 1 to 300 s). The URL under the `https://` `base_url`
  needs no key and serves `audio/flac` until `expires_at`; from then on,
  or with a bad signature, it returns 403. Only file ids the job published
  get links.
- When a job with a `callback_url` reaches `completed` or `failed`,
  `take_callbacks(now)` yields one callback whose body is the job object,
  with `X-Music-Source-Timestamp` and `X-Music-Source-Signature:
  sha256=hex(HMAC-SHA256(key, "<ts>.<body>"))` (`callback_signature`).
- Every other `/v1` call needs `Authorization: Bearer <key>` (401 otherwise).
  `seen()` records each request for assertions.

The default catalogue is album `alb-1` (UPC `000000026123`, two tracks)
and the single `trk-3`, which has only an ISRC. Each track's `flac` is an
original synthesized ~2 s sine tone tagged with ISRC, BARCODE, TITLE,
ARTIST, ALBUM, DISCNUMBER and TRACKNUMBER. No audio file is committed and
all identifiers are synthetic.
