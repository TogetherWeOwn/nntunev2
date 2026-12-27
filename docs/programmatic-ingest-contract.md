# Programmatic ingest session contract v1

This is the Day-1 contract for CLI clients and the Drop-Box Companion.
Activation requires `INGEST_STAGING_ENABLED=true` on the staging API Worker, Window 3
qualification and Security, Applied Cryptography and QA acceptance under
[ADR 0015](adr/0015-standard-s3-storage-boundary.md).

## HTTP and authorization
Use HTTPS and `Authorization: Bearer <native REST credential>` with scope
`ingest:submit` and a current server-side grant for the operation, environment
and library. Derive the principal from the credential and recheck expiry,
revocation and ownership before each operation and durable completion. IDs
for sessions and libraries are lowercase hyphenated UUIDv4 strings.
Every response includes `Cache-Control: no-store`. Nonempty bodies use UTF-8
JSON with `Content-Type: application/json`. Reject unknown and duplicate
fields, query parameters, and trailing JSON. Cap create and complete bodies at
128 KiB and 768 KiB respectively, the part request at 256 bytes, and status and
abort at zero bytes. Caps apply to encoded bodies. Clients send no API bearer
or cookies to S3.

- `POST /v1/ingest/sessions` requires `Idempotency-Key` and a body with
  `library_id`, `plaintext_bytes` (integer), `plaintext_sha256` (64 lowercase hex
  characters), `title`, `artist`, and optional `album` (strings). Title and
  artist are nonempty. The three strings together occupy at most 16,384 UTF-8
  bytes and contain no NUL. Omit `album` when absent. Empty album is distinct.
- A new session returns `201` with `session_id`, `state`, `expires_at`,
  `ciphertext_bytes`, `part_count`, `media_header` (96 lowercase hex characters)
  and `file_key` (64 lowercase hex characters). The API mints a fresh random
  FileKey and header, wraps the key using a Worker-secret KEK, and commits that
  binding before storage writes or key delivery. Only the first successful
  create response carries the raw FileKey. A matching create replay returns
  `200` with the same status fields as GET. If the first key response is lost,
  fetch the session, abort it and create with a new idempotency key. Discard
  the FileKey after sealing. Preserve exact ciphertext for retry.
- `GET /v1/ingest/sessions/{session_id}` returns `200` with `session_id`,
  `state` (`active`, `aborted`, `expired`, or `completed`) and `expires_at`
  (Unix seconds, floored). Expiry is the earlier of the 24-hour absolute
  deadline and the 60-minute idle deadline. The first accepted checksum for
  each part renews idle expiry, up to the absolute deadline. Status, create
  replay and URL reissue leave expiry unchanged. Terminal states are immutable.
- `POST /v1/ingest/sessions/{session_id}/parts/{part_number}` requests one
  presigned URL with `ciphertext_sha256` (padded standard Base64 of 32 bytes).
  The part number is decimal in `1..=part_count` without leading zeroes. `200` returns
  `url`, `expires_at` (Unix seconds), and `headers` with `content-length` and
  `x-amz-checksum-sha256` string values. Use the URL for one exact ciphertext
  part with HTTP PUT and those exact signed headers. Its expiry is at most
  five minutes and bounded by credential and session expiry. Hide URLs from
  logs and never follow redirects. Persist each part's first checksum before
  signing. A changed checksum conflicts. Preserve the opaque S3 ETag with quotes.
- `POST /v1/ingest/sessions/{session_id}/complete` takes `source` (the exact
  create fields) and `parts` (ordered array of `part_number`, `etag`, and
  `ciphertext_sha256` in the same encodings as above). Supply one receipt for
  each part, with a quoted ETag of at most 128 bytes. The bytes within its
  quotes must be nonempty visible ASCII other than a double quote. Matching completed
  replay returns the GET response. Only return `200` after authenticated
  readback and durable completion. Resolve uncertain outcomes by reading
  scoped status and retrying the same body while active. If the retry stays
  unresolved, abort and start a new session. The API alone sends
  CompleteMultipartUpload, verifying the provider part sizes, checksums and
  ETags and the exact completed version and ciphertext length. A success
  status carrying an S3 error or an unconfirmed write is insufficient.
  Completion reserves exclusive verification before opening the envelope.
  Confirmed authentication failure quarantines the candidate and aborts the
  session with a durable reconciliation intent before the API returns
  `422 invalid_media`. Other confirmed invalid plaintext also aborts the
  session. A lost verification outcome leaves the reservation occupied.
  If completion conflicts with that reservation, the client can query status
  or abort and create a fresh session with a new FileKey.
  A library stores the same plaintext once, whatever the tags say. If it already
  holds this file, completion returns `409 already_stored` after the readback.
  That answer is final: abort the session and do not send the file again.
- `POST /v1/ingest/sessions/{session_id}/abort` takes no body. `200` returns the
  GET response for `aborted`, including repeat requests. Abort and completion
  serialize under the same session fence. Abort tombstones the reservation and
  schedules reconciliation. Presigned URLs can remain usable at S3 until their
  signed expiry, so cleanup accounts for those writes. A tombstone never
  admits further completion or new URLs.

Errors have the single JSON field `error`. The stable status/code pairs are
`400 invalid_request`, `401 unauthenticated`, `403 forbidden`, `404 not_found`
(including disabled routes or a session outside the grant), `409 conflict`
(including mismatched replay, concurrent progress or incompatible terminal
state), `409 already_stored` (completion only), `413 body_too_large`,
`422 invalid_media`, and `503 unavailable` (including uncertain storage or
database outcomes). Do not log plaintext, claims, fingerprints, key material,
credentials or upload URLs.

## Reservation and deduplication
The idempotency key is 1–128 ASCII bytes in `0x21..=0x7e`. Its exact bytes are
scoped by the authorized `(environment, library, principal)`. The SHA-256
fingerprint input is `ingest-session-v1\0`, plaintext length as BE64, the 32
raw digest bytes, followed by title, artist, and album in order. Encode an
absent field as `00` and a present field as `01 || BE32(UTF-8 length) || UTF-8`.
Reserve the scoped tuple and fingerprint atomically. Changed fingerprints
conflict. Matching replays retain the identity and deadlines, including after
expiry or abort, for the lifetime of the reservation. A fresh lifecycle gets
a new session, object, generation, FileKey and nonce.

The API streams authoritative version-pinned ciphertext back, authenticates
all chunks with the wrapped key and independently verifies plaintext length,
SHA-256 and valid FLAC before committing completion. Derive ciphertext digest
sidecars from those authenticated bytes. Scope the plaintext digest map by
environment, library, plaintext length and SHA-256, with the inventory and
reference fences from Ranks 68, 72 and 75. Keep reuse and locators internal.

## Media object and part geometry
Declare `P = plaintext_bytes` in `1..=8589934592`. For
`L = ceil(P / 65536)` the object is the 48-byte media header followed by `L`
chunks, each with a 16-byte tag. Its exact length is `C = 48 + P + 16*L`.
Split the object from byte zero into `ceil(C / 5244160)` parts, at most
1,639. Part `n` starts at `5244160*(n-1)` and has signed length
`min(5244160, C - 5244160*(n-1))`. Parts can split chunks or tags. Nonfinal
chunks carry 65,536 plaintext bytes. An aligned final chunk is full and uses
the final-chunk flag. S3 receives the header and ciphertext/tag bytes only.
Provider-observed lengths must match every signed part length and `C`.
Playback authenticates complete chunks before returning a plaintext range.

Use `velmora.media.v1`, profile `nntune/media`, Random mode `01`. The header
is `N || commitment`, where `N` is the first 16 bytes of `media_header`.
HKDF-SHA256 extracts from FileKey with salt `N`. Expand 32 bytes with info
`velmora.media.v1/commit || 00 || 01 || nntune/media` for the commitment,
and with info `payload` for the chunk key. Here labels are ASCII and `00`
and `01` are single bytes. For zero-based chunk `i`, use ChaCha20-Poly1305
with nonce `BE88(i) || last_flag`, empty AAD, and append the tag after the
ciphertext. Check the entire header before sealing. Use one sequential
sealing lifecycle per key and header. If exact replay or trustworthy state
is lost, abort and reconcile before opening another lifecycle.

## Scheme 2 key envelope
The Worker-only 230-byte Scheme 2 record is
`prefix || zero_nonce || wrapped_key_and_tag`. Its 170-byte prefix is
`NNTMED01 || 00 || 02`, six 16-byte UUIDv4s (root version, environment,
library, object, generation, provider configuration version), `BE64(P)`,
`BE64(C)` and the exact 48-byte media header. HKDF-SHA256 uses the Worker KEK
as IKM, ASCII `nntune/s3-media/wrap-kdf/v2\0` as salt, and ASCII
`nntune/s3-media/wrap-key/v2\0` followed by the prefix as info. `\0` denotes
one NUL byte. The output is a 32-byte AES-256-GCM key. Use a 12-byte zero
nonce and AAD `nntune/s3-media/wrap/v2\0 || prefix` to wrap the 32-byte
FileKey with a 16-byte tag. Each root/context pair wraps at most one FileKey.
Retries use the persisted record. The KEK and Scheme 2 envelope stay on the
trusted side of the boundary. Neither is part of the S3 media object.

The [golden vectors](../crates/nntune-core/src/media_envelope_vectors.txt)
contain lowercase hex Scheme 2 records and `payload P C SHA256` rows giving
the complete ciphertext object digest. The payload rows use the FileKey
bytes `00..1f`, nonce bytes `a0..af`, and plaintext byte `i mod 251` at
zero-based position `i`. All inputs are synthetic.

## Staging custody
Pin the staging database with the `PROGRAMMATIC_INGEST_DATABASE_OID` Worker secret.

Use the existing [session migration](../migrations/0062_ingest_sessions.sql),
least-privilege upload writer, separate current authorization reader and
[migration procedure](ops.md#migrations) for any
schema additions. Keep catalogue publication and the automatic cleanup runner
separately gated. Qualify signed lengths and checksums, version readback and
abort reconciliation, including lifecycle expiry for unrecorded uploads.

## Verification budget

The completion claim belongs to one object and key lifecycle. A confirmed
reservation permits one verifier at a time, including both enrollment and
the final inventory readback. A known result settles that reservation.
An AEAD failure stops verification, retires the session and leaves the claim
quarantined. A process loss before settlement leaves the reservation
occupied. Successful opens and failures before AEAD spend no failure
allowance. This bounds concurrent overshoot at zero and the possible
authentication failures at one per lifecycle.

At the ADR's `2^20`-object planning scale, a five-year issuance count of at
most `2^20` lifecycles gives `v <= 2^21` including the extra trial per key.
A 64 KiB payload has 4,096 Poly1305 blocks. Applying the published single-key
construction term across independent payload keys gives
`2^21 * (4096 + 1) / 2^103 < 2^-69` before the primitive-security terms.
Scheme 2 uses one AES-GCM encryption per derived key and at most one failed
open. The specialist assessment must include both primitive-security terms,
the independent-key assumptions and the full issuance count, including
retired and failed lifecycles. [AEAD usage limits](https://www.ietf.org/archive/id/draft-irtf-cfrg-aead-limits-13.html#section-6.3)

Before any database restore, disarm and drain ingest. Before rearming, issue
a fresh wrapping root and root-version ID with the new admission policy.
The upload lookup requires that exact root version, so a restored reservation
under the previous version cannot obtain a new verification attempt.
Keep retired roots under the existing custody rules for retained envelopes.
This recovery sequence contributes zero additional attempts to a retired
ingest key. Playback and its own verification budget have separate gates.
