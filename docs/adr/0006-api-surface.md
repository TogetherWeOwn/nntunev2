# ADR 0006: API Surface (Native REST)

- **Status:** Accepted design; implementation and independent review gates remain.
- **Date:** 2026-10-13
- **Revised:** 2026-10-16 — versioned HMAC lookup, row-bound token envelopes,
  explicit native auth scope, library-scoped catalog reads,
  implementation acceptance requirements, public-playlist metadata-only rule,
  playlist public_id delete handle, and method-split step-up verification.
  No completed review score is claimed.
- **Revised:** 2026-11-03 — post-BYOP alignment
  ([ADR 0013](0013-shared-popularity-cache.md),
  [ADR 0014](0014-backend-provider-pool.md)): the native surface has no user
  provider, indexer or NZB endpoints. Users supply no Usenet credentials and
  no NZBs; NZB intake exists only on the separate admin ingest surface, and
  pool accounts are operator configuration, never a user API. The legacy
  `/v1/vault` endpoints in current code are removal-pending legacy, not
  target surface (tracked in `docs/api-delivery-map.md`). Playlist restore
  and cache refill resolve through the track's curated source and the
  backend pool; there is no own-provider fetch and no per-user cache grant.

## Context

Clients need a first-class API. Accounts use passkeys + email magic links:
there is no password to put in a query string (logs, threat-model §5).

## Decision

**One surface on one core:**

1. **Native REST (OpenAPI 3.1, `openapi.yaml` at repo root of `workers/api`):**
   the canonical API. `apps/web` uses only this. Resources: `/v1/{me,library,
   artists,releases,tracks,playlists,plays,search,stream}`. There is no
   `/v1/providers`, `/v1/indexers` or user NZB resource (2026-11-03
   revision): provider accounts are service pool configuration (ADR 0014)
   and NZB intake is admin-only ingest, neither reachable from a user
   session or a scoped native credential. Delete entry points:
   `DELETE /v1/account`, `DELETE
   /v1/libraries/{id}` (`libraries.id` UUID), `DELETE /v1/playlists/{public_id}`
   (playlist `public_id` TEXT; the `delete_operations.container_id` TEXT holds
   that handle, ADR 0002), `POST
   /v1/account/cancel-deletion` and `GET
   /v1/operations/{operation_id}`. Each DELETE marks `deleting_at`, persists a
   `delete_operations` row (ADR 0002 rule 3) and returns `202` with the operation
   id; a repeat DELETE returns the existing operation id with `202`. The status
   endpoint is owner-scoped (caller must own the row) and reports
   `scheduled`/`pending`/`running`/`failed`, plus `done` for retained
   library/playlist rows; for account (`scheduled`) rows the body also carries
   `erase_after`, so the client can show when erasure starts and whether
   cancel-deletion is still possible — a fresh account deletion polls as
   `scheduled` with the 24-hour deadline through the whole grace window.
   An erased account's result arrives by confirmation email and its old
   operation id is thereafter `404`. Authenticated writes fenced by a marker
   return `409` with `account_deleting` or `container_deleting` plus the
   operation id; unauthenticated auth calls on a fenced account return the
   generic unknown-account response instead (ADR 0002 rule 3). The
   executor is the `delete` Workflow with hourly `delete-sweep` resume, not a
   bare FK cascade. `DELETE /v1/account` additionally requires a fresh
   action-bound single-use step-up proof, stored in the `step_up_proofs` table
   (ADR 0002) and issued through two declared endpoints: `POST
   /v1/account/step-up/begin {action, method}` (in one transaction retires any prior live row for the same session and action,
   then creates the proof row and issues the passkey challenge or sends the magic link
   with purpose `step-up:<action>:<proof_id>`, storing its `challenge_id` /
   `token_hash`; 5/hour per session+action; the credential row is written with
   `purpose='step-up'` plus the proof id, while login issue writes
   `purpose='login'`, so the login claim/assertion paths — which predicate
   `purpose='login'` — match zero rows for a step-up credential, return the
   generic failure, create no session, and leave it unconsumed) and `POST
   /v1/account/step-up/complete {proof_id, ...}` (canonical lock-then-verify
   predicate in ADR 0002: lock the live proof by id/session/action with
   `verified_at IS NULL AND consumed_at IS NULL` and unexpired, then verify by
   method with `purpose='step-up'` — magic-link: constant-time compare SHA-256
   of the presented token to the bound `token_hash`; passkey-uv: the
   assertion's challenge must equal the bound `challenge_id` AND rp_id/origin
   must match AND the signature must verify against a
   `webauthn_credentials.public_key` row of the same user AND the UV flag must
   be set AND the presented counter must pass the pinned compare-and-set in
   ADR 0002 (presented strictly greater than stored advances it; stored=0
   with presented=0 verifies without advancing, per main
   `migrations/0002_auth_vault.sql:22` DEFAULT 0 — a bare challenge-id match
   never sets `verified_at`, per main `workers/api/src/auth.rs` where
   `verify_and_consume_challenge` is a lifecycle gate only) — any failure
   increments `attempts` without any credential term and returns 403, a pass
   sets `verified_at`; 10/15min per proof, 5 failures lock at `attempts`=5,
   then re-begin; a login credential never verifies a proof, and
   the step-up claim path never creates a session). `DELETE /v1/account
   {proof_id}` (and `POST /v1/account/cancel-deletion {proof_id}`) consumes the
   proof atomically under the canonical consume predicate in ADR 0002
   (`verified_at IS NOT NULL AND consumed_at IS NULL` plus id, session, action,
   and expiry — no credential term, since complete already spent the
   credential; issued within the last 15 minutes for this user, session and
   action), so an issued-but-unclaimed link, a link claimed for another
   purpose, a replayed proof, a proof from a different session, or a stale
   login-time proof never satisfies it (ADR 0008 single-use invariants apply).
   Missing, expired, unverified or mismatched proofs fail with `403` and
   `code: step_up_required`; replaying an already-consumed proof fails with
   `403` and `code: step_up_consumed`.
   The endpoint writes an `audit_log` row and sends a
   confirmation email; erasure starts only after a 24-hour cancellable grace
   window with `deleting_at` set, during which `POST
   /v1/account/cancel-deletion` (same consumed step-up) clears the marker and
   the operation via the compare-and-set in ADR 0002 rule 3. Cancel during
   grace needs a fresh login plus step-up when the session has lapsed (sessions
   keep the ADR 0008 one-day absolute cap); login, step-up, audit and the
   cancel call are exempt from the `deleting_at` fence ONLY while the account
   operation is `scheduled` — once it is `running` authenticated calls fail
   closed with typed `409 account_deleting`, while unauthenticated magic-link
   issue/login/challenge calls return the generic unknown-account response with
   no link sent (ADR 0002 rule 3) — all data writers stay fenced. Account completion pseudonymizes `audit_log` and deletes
   `auth_challenges` per ADR 0002 rule 3. Library/playlist deletes have no grace window.
   Auth at launch otherwise: the existing session cookie. Native REST bearer keys are
   deferred to a separate scoped-credential design.
   Versioned (`/v1`); breaking changes ship `/v2` alongside, never mutate `/v1`.

### Rules

- One auth/session layer; caps in ADR 0004 apply.
- Catalog access is library-scoped by default (ADR 0002 §6): every read or
  write that takes or returns a catalog id — native `/v1/artists`,
  `/v1/releases`, `/v1/tracks`, `/v1/search`, `/v1/playlists` (including
  embedded track rows), `/v1/plays` and `/v1/library`, and any
  list call where it lists catalog rows — resolves ids only
  through the caller's own `library_tracks` memberships. A non-member id
  returns 404. By owner decision (2026-12-07)
  `/v1/search`, `GET /v1/releases/{mbid}` and `GET /v1/tracks/{recording_mbid}`
  instead read the whole MusicBrainz mirror for any member or service key and
  flag each recording `available` (true only when the caller's ledger or
  private publication holds it); ids the mirror lacks stay 404. Lists,
  playback, streaming and writes stay member-scoped.
  Public playlists (`is_public=TRUE`) are metadata-only for non-owners: name
  and entry count only, never embedded track rows, catalog ids, tags,
  `coverart:` ids, or legacy `items` (ADR 0002 §6 narrows the merged
  `playlist_read_statement`, which returned `items` to any caller under
  `WHERE public_id=$1 AND (owner_user_id=$2 OR is_public=TRUE)`; the
  `playlist_list_statement` never returned `items` — it already selects only
  `public_id, name, is_public` — and gains only the entry count). The merged `/api/playlists` routes are mapped onto
  `/v1/playlists` (or retired with the statements above) — no parallel
  `/api/playlists` contract survives this ADR.
  Membership and playlist writes are ownership-checked per ADR 0002 §6 and cannot
  self-assert another user's rows: a playlist write needs the same library
  membership reads need, and entries whose track left
  every caller library stay as dormant tombstones (stable positions/counts;
  `playlist_tracks.track_id` remains non-NULL; dormancy means no caller
  `library_tracks` membership; stream/scrobble 404). The track's encrypted
  curated source (ADR 0002, 2026-11-03 revision) is service-owned catalogue
  data, retained independently of any user's entries; the entry-keyed restore
  `POST /v1/playlists/{playlist_id}/entries/{entry_id}/restore` with body
  `{library_id}` restores membership — it resolves playlist, entry, and library
  ownership first and requires `entry_id` to belong to the path
  `{playlist_id}` (mismatch is 404, even if both playlists
  belong to the caller), then resolves the track through the entry plus its curated
  `track_sources` row, never through a caller-supplied catalog id — after
  which ordinary playback serves from the shared cache or refills it through
  the backend pool (ADR 0013/0014; ADR 0002 rules 3 and 6 as revised). A plain
  library write with a non-member track id stays 404 and cannot restore;
  another user's entry id or a dormant entry whose track has no curated
  source is 404. Neither a dormant entry nor the curated source authorizes
  a read by itself. Cover art takes only the
  opaque `coverart:{release_id}` id and checks
  release membership **before** resolving `release_art`, reading bytes or refilling.
  The primary is the sole launch rendition, `original`. Art uses membership plus
  current entitlement (ADR 0002 rule 4 / ADR 0004),
  **no audio grant** (per-user cache grants are retired, not signed stream grants, ADR 0013): the post-write
  `art` stage/refill uses embedded selectors from the curated source recorded
  at admin ingest, or CAA from a verified release
  MBID (ADR 0003 as restated by ADR 0013, bounded prefix, per-user concurrency cap, negative-cache rules). Expired/missing art pointers or objects use that same bounded
  refill; unavailable art returns 404, temporary upstream failure a retryable
  error. Serve privately, never by raw hash or public R2 URL. A new endpoint that
  takes or returns a catalog id is denied until it declares how it applies this gate.
- The REST OpenAPI spec is generated from code (Rust types → schema), checked
  into the repo, and CI-diffed: spec drift fails the build.

## Consequences

- Third-party playback + library browse require an existing caller library
  membership (or an own dormant entry restored under the gate above).
  The invite-scoped browser `GET /api/library` also projects exact private
  publication admissions while the invite and source are eligible. These
  admissions authorize that projection under the private-listening policy.
  The playlist contract independently requires an active, owned Library with
  a matching `library_tracks` row for canonical track access and append.
  Without that membership, append returns 404 and existing entries stay dormant.
  This alignment does not ship or specify an entitled catalogue discovery/add
  surface to create a new subscriber's first membership (ADR 0002 §6).
  Third-party playback and library browse for a subscriber with neither
  membership nor an own dormant entry remain unavailable until that separately
  gated surface ships;
  there is no unconditional day-one availability promise. Admin ingest alone
  does not provision subscriber memberships, and raw-id adds remain 404.
  There is no provider management on any user surface; ingest is admin-only,
  never part of the user REST API.
- **Implementation alignment:** the implementation serves collection audio only behind a verified, track-bound signed stream
  grant — minted at the API issuance gate after entitlement checks —
  through the global `track_media` mapping (ADR 0013). This supersedes
  the per-user `track_media` + `user_cache_grants` own-provider rule this
  bullet originally adopted from ADR 0003, retired 2026-11-03 with the
  BYOP model; cache presence is never authorization.
  This is an acceptance contract, not a claim that the code has migrated.
  Already merged changes need additive follow-up migrations; do not edit an
  applied migration or rely on `CREATE TABLE IF NOT EXISTS` to change it.
  Tests include stream-grant verification (forged, expired and wrong-track
  grants refused before any source contact).

### First Library membership handoff

The first-membership producer is undecided. The protected private-listening
caller authenticates a stepped-up issuer, resolves the recipient from a
separately selected redeemed invite, and commits a publication and an
invite-scoped browser admission. Its replay verifies the committed
publication and admission for that recipient. The admission record binds
`(invite_id, recipient_id, track_id, accepted_seq, object_id)` and carries no
destination in `public.libraries`. `library_scope.library_id` in that policy
identifies a shared storage namespace. It cannot select a member's Library.
[Protected caller](../../workers/api/src/handlers/private_trial/caller.rs) ·
[Replay](../../workers/api/src/handlers/private_trial/replay.sql) ·
[Admission write](../../workers/api/src/private_library_admit.sql)

Any first-membership writer requires an explicit server-side caller from a
separately specified entitled catalogue-add flow. That caller must prove a
current authorized action for one active owner, one independently selected
active Library owned by that account, and one exact canonical occurrence.
Bind the owner's identity to the authenticated principal for an owner action.
Any delegated action requires explicit authority to act for that owner and
proof of the same destination binding. The publisher's job owner, invite
issuer role, invite redemption, browser visibility and playback entitlement
alone convey no such authority. The producer decision must name the actor,
the action that authorizes the write, how the destination is selected, and
how the authorization expires or is revoked before use. It must also define
how to recognize a retry and prevent an already committed action from
recreating a membership the owner later removed.

For an already trusted S3 publication, resolve the local `tracks.id` from
the committed publisher result and revalidate the current source binding
(`track_id`, `source_job_id`, `accepted_seq`, `object_id`) against that result
and its verified object/version in the approved shared storage scope. A
superseded source, an unavailable or deleting object, a recording MBID, and
a raw track UUID cannot supply this proof. If a future producer uses private
listening as an input, it also needs the exact currently eligible invite and
recipient admission matched to that same source. The separate write authority
above is still required. [Publication integration](https://github.com/TogetherWeOwn/nntunev2/pull/1744) ·
[Publisher](../../workers/ingest/src/catalogue_publication.rs) ·
[Source binding](../../workers/ingest/src/catalogue_publication/source.sql) ·
[Browser projection](../../workers/api/src/private_library_page.sql)

The S3 publisher records this proof in `catalogue_s3_sources`. Before using
it for membership, specify how the S3 binding satisfies the curated-source
requirement in [ADR 0002](0002-data-model.md), which describes `track_sources`.
For any admitted local release, the same transaction must also follow ADR
0002's release serializer and conditional art invalidation rules. Under that
serializer, compare the selected artwork source before and after membership
insertion. Invalidate the cached artwork pointer in the membership transaction
only when that selection changes.

Once a producer is specified, prove the handoff in disposable PostgreSQL with
synthetic data. Start with a committed publication and two empty Libraries
owned by the same account. Lock the active account, then the selected active
Library, and validate the authorization and publication through commit under
the [deletion rules](0002-data-model.md). Create exactly one
`(library_id, track_id)` row in the selected Library. An authorized retry
while that row exists preserves `added_at`. Replaying the committed action
after removal must leave the row absent. Check that an expired action,
account or Library deletion marker, superseded source, or rolled-back write
leaves both Libraries empty when they started empty. For local releases,
exercise both artwork cases with synthetic rows. A selection change clears
the cached pointer in the membership commit, and an unchanged selection
preserves it. Playlist edits and foreign-member refusals remain covered by
the playlist contract.
[Playlist persistence rehearsal](https://github.com/TogetherWeOwn/nntunev2/pull/1526) ·
[Unmounted playlist store](https://github.com/TogetherWeOwn/nntunev2/pull/1570) ·
[Companion exact occurrence rehearsal](https://github.com/TogetherWeOwn/nntunev2/pull/1984)
