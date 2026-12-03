# nntune-test-music-source

In-process stub of the generic music-source API (wire contract v1, shared
with the `nntune-music-source` client) for the missing-track request
pipeline tests. No network listener, no new dependencies, injected clock.

- `GET /v1/search?isrc=` / `?upc=` / `?artist=&title=` returns
  `{results:[{source_id, album_source_id, kind, isrc, upc, artist, title,
  album, disc_number, track_number, duration_ms}]}`.
- Every `/v1` call needs `Authorization: Bearer <key>` (401 otherwise).
  `seen()` records each request for assertions.

The default catalogue is album `alb-1` (UPC `000000026123`, two tracks)
and the single `trk-3`, which has only an ISRC. Each track's `flac` is an
original synthesized ~2 s sine tone tagged with ISRC, BARCODE, TITLE,
ARTIST, ALBUM, DISCNUMBER and TRACKNUMBER. No audio file is committed and
all identifiers are synthetic.
