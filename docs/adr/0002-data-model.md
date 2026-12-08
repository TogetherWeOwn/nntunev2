# ADR 0002: Data Model + ERD (PlanetScale Postgres via Hyperdrive)

- **Status:** Accepted design; implementation and independent review gates remain.
- **Date:** 2026-10-13
- **Revised:** 2026-10-15 — preserve merged auth; pin catalog identity, atomic
  stream accounting, relational price mappings and bounded renewal settlement;
  define the audio-manifest producer and mirror-only shared-catalog authority;
  add library-scoped catalog reads, same-job dedup, and text/compilation grouping;
  gate position-collapse on identity, define candidate sets with dominant-artist
  rule, unify playlist/library predicates with dormant entries, add release_art
  cover-art path, and specify fenced account deletion, FK order and local-catalog GC;
  align playlists with applied 0003_library.sql (evolution, not CREATE) and make
  step-up complete lock-then-verify so failed attempts increment to the cap;
  fix delete-ops container typing, public-playlist metadata rule, merged playlist
  SQL rework list, and passkey-uv assertion verification.
- **Revised:** 2026-10-17 — bound playlist migration work to safe pre-cutover
  preparations and one atomic migration/backfill/read-write cutover PR; state the
  one-day limit and required fixtures/checks without permitting partial cutovers.
- **Revised:** 2026-10-18 — slice-1 per-play precursor: `migrations/0020_stream_play_ledger.sql`
  creates `stream_play_ledger` (one row per billed play window, `play:` idempotency keys,
  monthly `period_month` folds).
- **Revised:** 2026-11-03 — product model (ADR 0004/0005 revision):
  plans are `free` (reserved, non-selectable) / `plus` / `pro` / `max` with only
  price, stream-hours and concurrency columns (ingest/library/cache plan
  dimensions dropped); trial columns dropped (`billing_accounts.trial_started_at`,
  `subscriptions.trial_end`) and a Stripe-reported `trialing` is an unknown,
  fail-closed, non-slot-reserving status; the daily `usage_ledger` is dropped —
  monthly usage is the direct `SUM(user, period_month)` fold over
  `stream_play_ledger`, and the ingest daily count derives from `ingest_jobs`
  accepted rows.
- **Revised:** 2026-11-03 — post-BYOP alignment; see the revision section
  directly below. Where the original text conflicts with it, the revision,
  [ADR 0013](0013-shared-popularity-cache.md) and
  [ADR 0014](0014-backend-provider-pool.md) win.
- **Baseline inspected:** main `553902652cc8f5bea149c3a1bfbc55725ce5f757`
  (includes `migrations/0001_mb_mirror.sql`, `0002_auth_vault.sql` and
  `0003_library.sql` via #28 plus `workers/api/src/library.rs` playlist
  statements). Auth, ingest, core, scaffold and MB work are merged,
  not in-flight assumptions.

## Revision 2026-11-03 — post-BYOP alignment

Users no longer bring providers or NZBs. There is one shared, curated
catalogue: an admin ingests content, NNTP fetching uses service backend
accounts (ADR 0014), and the cache is one shared popularity cache
(ADR 0013). Every per-user provider/source/grant construction below was
designed to prove *a user's own provider* fetched the bytes; that premise
is gone. This section is normative for target behaviour. Applied migrations
are unchanged — every change here lands as a forward migration, and stored
user credentials are purged, never migrated into the pool.

| Original (BYOP-era) model | Target after this revision |
|---|---|
| `provider_vaults` (one envelope row per user) and additive per-user `providers` rows | Retired. Replaced by `pool_providers` (ADR 0014 registry: `id`, `label`, `host`, `port`, `tls`, `username`, `secret_ref`, `can_read`, `can_post`, `max_connections`, `backbone`, `tier`, `enabled`); the envelope crypto of rule 1 and ADR 0008 homes pool rows with the pool account id as AAD owner. Ingest/stream attribution `provider_id` re-points at `pool_providers.id`. |
| Per-user `indexers` rows (user-supplied Newznab URL + key) | Retired as user data. No user supplies an indexer URL or key; any indexer use is service/admin configuration under the admin-ingest SSRF boundary. |
| `user_cache_grants` + own-provider byte proof (rules 3 and 6, sweep/GC grant steps, the `(user_id, provider_id)` FK discipline) | Retired (ADR 0013). Serving authorization is: authenticated caller, active entitlement, track available in the shared catalogue. Cache presence is never authorization; ADR 0013's no-oracle and publication/sweep rules still bind. |
| Per-user `track_media` (`user_id` in the PK, per-user bad-match isolation) | Global: one curated track → content-hash mapping per track, published by the service (ingest verification or ADR 0013 cache fill). A bad admin match is corrected for everyone by republishing — the deliberate trade recorded in ADR 0013. |
| Per-user `track_sources` (PK `(user_id, track_id)`, retained only while that user holds library/playlist references) | Curated source: one service-owned source per track (PK `(track_id)`), written by admin ingest. Retention follows catalogue lifecycle, not any user's membership; removing a track from libraries/playlists never deletes it. The envelope format is unchanged, but the AAD inputs are service-owned (rule 1): `owner_scope` is the tagged curated-source scope, never a user id, and `row_key` is `track_id`. Legacy per-user source payloads are retired, never carried over: their ciphertext is bound to `(user_id, track_id)` AAD and cannot be re-bound by copying, and user-sourced payloads do not become shared catalogue provenance — curated sources are created fresh by admin ingest under the new AAD, and the forward migration deletes the legacy per-user rows. Source ordering is persisted as `accepted_seq` copies on `track_sources`/`track_media` (§6), so replacement and serving never need the ingesting job row to still exist. |
| `plans.cache_bytes_budget`, `cache_retention_days`, `cache_priority`; the per-user `cache_bytes` gauge (rule 3, ADR 0004) | Retired. One global gauge against ADR 0013's `popcache.cap_bytes`; migration `0026_plan_reseed_no_trial.sql` drops these plan columns (ADR 0004). |
| Rule 3 writers: user-scoped `ingest_jobs` accept; stream worker publishing per-user media/grants "after full own-provider fetch" | Ingest is admin-initiated (`ingest_jobs.user_id` records the acting admin; the fixed, non-plan daily intake safety limit follows ADR 0004, not a retired plan dimension). The stream worker publishes no per-user rows: on a cache miss it fetches through the pool, and ADR 0013 fills publish the global mapping asynchronously. Eviction deletes mappings/objects per ADR 0013, never sources. |
| Rule 3 deletion / §6 predicates keyed on own source, own grants, own media (both-counts-zero source cleanup, grant batches, "own source proves the caller's import", playlist source predicate, restore via retained own source + own-provider rebuild, local-row owner = ingesting user) | Superseded. Account/library/playlist deletion removes only user-owned rows (memberships, playlist entries, plays, credentials, the legacy vault row). It never deletes curated sources, global media mappings or cache objects. Library/playlist writes still require the caller's own membership (ADR 0006 gate), but no own source: playability needs a curated source for the track, and entry-keyed restore resolves through the entry plus that curated source. Local catalogue rows are owned by the ingest job/catalogue, not by an end user. Periodic local-catalog GC enumerates by `local_key` presence, not job provenance (rule 3). A local track whose provenance was nulled by an ingesting admin's erasure is collectible only when it has neither library/playlist references nor a retained curated source. A source-pinned track survives even at zero memberships until explicit catalogue-lifecycle retirement; source/media/event and other restrictive FK children are removed before the track, and empty release/artist rows only after their children are gone (rule 3). |

What does **not** change: catalog identity, matching and the manifest
producer (§6 mechanics now run for admin ingest into the shared catalogue),
the envelope format (rule 1; only the source rows' AAD owner/row inputs
change, as specified there), Subsonic credentials (rule 2), entitlement
(rule 4), flows/partitions (rule 5), the fenced-deletion machinery for
user-owned data, and library-scoped read gating as the launch access rule.
Whether catalogue browsing stays library-scoped once the catalogue is
shared is the catalogue/playback records' call, not this revision's.

## Context and compatibility boundary

All relational data uses PlanetScale Postgres through Hyperdrive. The app uses
`nntunev2_staging` in staging; the mirror uses its separate cluster. `docs/ops.md`
is authoritative for provisioned targets. A production binding does not mean a
clean application DB or production writes/migrations are approved.

**Preserve the implemented auth schema.** `migrations/0002_auth_vault.sql` and
[ADR 0008](0008-auth-vault-sessions.md) remain authoritative. The earlier draft's
replacement of auth TEXT ids/BIGINT timestamps with UUID/timestamptz is withdrawn.
New `user_id` FKs are **TEXT**, matching `users.id`; do not cast or regenerate
existing identities. New app-domain ids may be UUID and new app timestamps are
`timestamptz`. Convert legacy epoch **seconds** at explicit DTO boundaries
(`to_timestamp(value)` / epoch extraction), not via implicit SQL casts.

### Existing auth tables — retained, not recreated

```text
users                 id TEXT PK, email TEXT UNIQUE, created_at BIGINT,
                      invite_code_hash TEXT NULL
webauthn_credentials   cred_id TEXT PK, user_id TEXT FK, public_key BYTEA,
                      sign_count BIGINT DEFAULT 0, registered_at BIGINT
auth_challenges       id TEXT PK, user_id TEXT NULL (no FK in current schema),
                      rp_id TEXT, origin TEXT, expires_at BIGINT,
                      consumed BOOLEAN DEFAULT FALSE
magic_link_tokens     token_hash TEXT PK, user_id TEXT FK, email TEXT,
                      issued_at BIGINT, expires_at BIGINT, used BOOLEAN DEFAULT FALSE
sessions              id TEXT PK, user_id TEXT FK, created_at BIGINT,
                      expires_at BIGINT, rotation_counter INTEGER DEFAULT 0,
                      revoked BOOLEAN DEFAULT FALSE
provider_vaults       user_id TEXT PK/FK, kek_version INTEGER,
                      dek_wrapped_nonce TEXT, dek_wrapped TEXT,
                      payload_nonce TEXT, payload TEXT,
                      indexer_configured BOOLEAN DEFAULT FALSE, updated_at BIGINT
invite_codes          code_hash TEXT PK, used BOOLEAN DEFAULT FALSE, created_at BIGINT
audit_log             id BIGSERIAL PK, user_id TEXT, action TEXT,
                      ok BOOLEAN, source_ip TEXT, at BIGINT
```

Nullability/FKs not repeated above are as defined by that migration. In
particular, `sessions.rotation_counter` and `revoked` are not replaced by a
`revoked_at` invention. Refresh must conditionally advance the stored counter,
commit exactly one updated row, then send the cookie (ADR 0008). Auth challenges
and audit rows are not silently given new cascade constraints by this diagram.
`audit_log.user_id` and `audit_log.source_ip` stay `NOT NULL` per the applied
migration (pseudonymization uses the fixed sentinels `'deleted'` /
`'redacted'`, never NULL — rule 3); `audit_log` lookups reuse the existing
`idx_audit_user`, so no additive audit index is created. Only
`auth_challenges` gains an additive `INDEX (user_id)` for account completion,
which deletes `auth_challenges` rows by `user_id` and pseudonymizes
`audit_log` rows by `user_id` (rule 3).

### Additive target tables — implementation work remains

Unless stated otherwise, new ids are UUID, timestamps are `timestamptz`, and
`user_id` is TEXT FK → users. Encryption field groups are expanded in rule 1.
`users.deleting_at timestamptz NULL` is an additive column on the retained auth
schema, not part of the already-applied auth migration.

```text
subsonic_credentials  id PK, user_id FK, label,
                      subsonic_username TEXT UNIQUE (generated non-PII),
                      api_key_hmac TEXT NULL, pepper_version INTEGER NULL,
                      UNIQUE (pepper_version, api_key_hmac),
                      token_secret_encrypted BYTEA NULL + token_* envelope fields,
                      auth_mode TEXT ('apikey'|'token'|'both', default 'apikey'),
                      scope TEXT DEFAULT 'subsonic', created_at, last_used_at, revoked_at
plans                 id TEXT PK ('free' reserved/non-selectable,'plus','pro','max'),
                      price_cents, stream_hours_month, max_concurrent_streams
plan_prices           stripe_price_id TEXT PK, plan_id FK → plans NOT NULL,
                      currency TEXT NOT NULL, price_cents INTEGER NOT NULL,
                      billing_interval TEXT NOT NULL, livemode BOOLEAN NOT NULL,
                      selectable BOOLEAN NOT NULL DEFAULT FALSE,
                      partial UNIQUE (plan_id) WHERE selectable
billing_accounts      user_id TEXT PK/FK, stripe_customer_id TEXT UNIQUE NULL
billing_operations    id PK, user_id FK, kind TEXT, state TEXT,
                      request_key TEXT UNIQUE, request_payload JSONB,
                      stripe_subscription_id TEXT NULL, stripe_invoice_id TEXT NULL,
                      pending_update_expires_at NULL, created_at, updated_at,
                      partial UNIQUE (user_id) WHERE state IN
                      ('pending','submitted','needs_reconcile')
billing_webhook_events stripe_event_id TEXT PK, received_at, processed_at NULL
subscriptions         id PK, user_id FK,
                      stripe_subscription_id TEXT UNIQUE NOT NULL,
                      stripe_customer_id TEXT NOT NULL,
                      stripe_subscription_item_id TEXT NOT NULL,
                      stripe_price_id TEXT NOT NULL (observed provider state),
                      plan_id FK → plans (last confirmed entitlement plan),
                      status TEXT (Stripe status, rule 4), current_period_end,
                      cancel_at_period_end BOOLEAN DEFAULT FALSE,
                      paid_through_at NULL, paid_invoice_id TEXT NULL,
                      grace_until NULL,
                      partial UNIQUE (user_id) WHERE status IN
                      ('incomplete','active','past_due','unpaid','paused')
ingest_jobs           id PK, user_id FK, idempotency_key TEXT, accepted_at,
                      accepted_seq BIGINT GENERATED ALWAYS AS IDENTITY UNIQUE,
                      -- monotonic acceptance order, DB-assigned at the
                      -- admission INSERT (the point of acceptance): the sole
                      -- source-ordering truth (§6). accepted_at is
                      -- caller-bound and is never an ordering input. Copied
                      -- onto track_sources/track_media at write so ordering
                      -- survives job erasure
                      status TEXT ('queued'|'running'|'done'|'failed'),
                      UNIQUE (user_id, idempotency_key)
ingest_originals      job_id TEXT PK, -- immutable original identity/AAD input;
                      -- target: no FK to ingest_jobs (applied 0034: RESTRICT).
                      -- Service-owned, no-expiry encrypted raw NZB; retain all
                      -- content/envelope fields from 0034. Account erasure
                      -- removes the job, not this original; see rule 3.
pool_providers        id PK, label, host, port, tls, username,
                      secret_ref (envelope ciphertext, rule 1; never plaintext),
                      can_read BOOLEAN, can_post BOOLEAN,
                      max_connections INTEGER, backbone TEXT, tier INTEGER,
                      enabled BOOLEAN, created_at, last_verified_at
                      -- service-owned accounts (ADR 0014); replaces the retired
                      -- per-user `providers` table. No user FK.
indexers              retired as user data 2026-11-03: no per-user rows;
                      any indexer is service/admin configuration only
libraries             id UUID PK, user_id FK, name, created_at, deleting_at NULL
artists               id PK, mbid UUID NULL (MB artist), local_key TEXT UNIQUE NULL,
                      local_job_id UUID NULL FK → ingest_jobs ON DELETE SET NULL
                      (indexed provenance path; required at ingest write while
                      the job lives, nulled when the job is erased — the applied
                      NOT-NULL-when-local_key owner invariant is superseded
                      2026-11-03: local rows are catalogue-owned, not job-owned),
                      name, partial UNIQUE (mbid) WHERE mbid IS NOT NULL,
                      INDEX (local_job_id) WHERE local_job_id IS NOT NULL
                      -- the UNIQUE (local_key) index doubles as the periodic
                      -- GC enumeration path (`local_key IS NOT NULL` presence
                      -- test, contents never parsed); it survives provenance
                      -- nulling, the local_job_id index does not
releases              id PK, mbid UUID NULL (MB release), local_key TEXT UNIQUE NULL,
                      local_job_id UUID NULL FK → ingest_jobs ON DELETE SET NULL
                      (same provenance rule as artists),
                      release_mbid_hint UUID NULL (non-canonical reconciliation hint),
                      artist_id FK, title, release_type, year,
                      partial UNIQUE (mbid) WHERE mbid IS NOT NULL,
                      INDEX (local_job_id) WHERE local_job_id IS NOT NULL
                      -- UNIQUE (local_key): periodic GC enumeration, as artists
tracks                id PK, mbid UUID NULL INDEXED (MB recording, NOT unique),
                      release_id FK NOT NULL, title, medium_no INTEGER NOT NULL,
                      track_no INTEGER NOT NULL, duration_ms,
                      UNIQUE (release_id, medium_no, track_no)
release_art           release_id FK → releases ON DELETE CASCADE,
                      rendition TEXT NOT NULL DEFAULT 'original',
                      source_kind TEXT NOT NULL ('embedded'|'caa'),
                      content_hash TEXT NULL FK → cache_objects ON DELETE RESTRICT,
                      last_served_at NULL, retry_after NULL,
                      last_failure TEXT NULL ('unavailable'|'transient'),
                      transient_failures SMALLINT NOT NULL DEFAULT 0
                        CHECK (transient_failures >= 0 AND transient_failures <= 3),
                      created_at, updated_at,
                      PK (release_id, rendition), -- durable source, nullable cache pointer
                      INDEX (content_hash) WHERE content_hash IS NOT NULL
                        -- sweep step 5 mark test
library_tracks        library_id FK, track_id FK, added_at, PK (library_id, track_id),
                      INDEX (track_id) -- GC reference test + track-delete RI path
track_sources         track_id FK, source_job_id NULL FK → ingest_jobs
                      ON DELETE SET NULL, -- durable service provenance, not
                      -- user data: survives erasure of the acting admin's job
                      -- rows (applied schema: NOT NULL ON DELETE RESTRICT)
                      accepted_seq BIGINT NOT NULL, -- plain copy of the
                      -- ingesting job's accepted_seq (not an FK, never
                      -- nulled): the replacement/serving ordering key (§6)
                      nzb_ref_encrypted BYTEA + nzb_ref_* envelope fields,
                      PK (track_id), -- curated source, one per track (2026-11-03;
                      -- was per-user PK (user_id, track_id) in the applied schema)
                      INDEX (source_job_id) -- ingest_jobs-delete RI path
track_media           track_id FK, source_job_id NULL FK → ingest_jobs
                      ON DELETE SET NULL, -- provenance only, as track_sources
                      accepted_seq BIGINT NOT NULL, -- as track_sources: the
                      -- producing job's seq; serving matches on this copy
                      content_hash FK → cache_objects, format TEXT, bitrate INTEGER,
                      verified_at, last_served_at,
                      PK (track_id, content_hash),
                      -- global mapping (ADR 0013; was per-user in applied schema,
                      -- PK (user_id, track_id, source_job_id, content_hash))
                      INDEX (track_id), -- GC/track-delete RI path
                      INDEX (source_job_id), -- ingest_jobs-delete RI path
                      INDEX (content_hash) -- sweep step 5 mark test
user_cache_grants     retired 2026-11-03 (ADR 0013): exists only in the applied
                      schema until the forward drop migration; no target
                      reader or writer may depend on it
cache_objects         content_hash TEXT PK (sha256 hex), byte_size BIGINT,
                      r2_bucket TEXT, r2_key TEXT,
                      ref_count BIGINT (advisory), created_at, last_verified_at
playlists             EVOLUTION of applied migrations/0003_library.sql playlists
                      (retained: id BIGSERIAL internal row key NEVER returned,
                      public_id TEXT UNIQUE external handle (22-char base64url
                      from `new_public_id`), owner_user_id TEXT
                      FK → users = owner, name, items JSONB legacy, is_public,
                      created_at BIGINT); forward migration ADDS deleting_at
                      timestamptz NULL only — never CREATEs a second playlists
                      table (bare CREATE would collide/no-op on the existing
                      incompatible shape). playlist_tracks.playlist_id BIGINT
                      FK → playlists(id) internal; APIs take public_id TEXT.
                      Legacy items JSONB rows are backfilled to playlist_tracks
                      where the opaque ref resolves, kept read-only during
                      transition and readable by the owner only (never returned
                      to a non-owner, §6), then the column is dropped by a later
                      migration — never dual-written. `is_public` is retained
                      for list visibility, but non-owner reads of a public
                      playlist return metadata only (name, entry count — no
                      track rows, catalog ids, tags, or legacy items, §6).
                      genres table from 0003 retained as-is,
                      out of scope here; genre support needs its own ADR.
playlist_tracks       id UUID PK (opaque entry handle, returned as {entry_id}
                      in URLs/tombstones/cursors; never sequential),
                      playlist_id BIGINT NOT NULL FK → playlists(id)
                      ON DELETE RESTRICT,
                      track_id UUID NOT NULL FK → tracks(id) ON DELETE RESTRICT
                      (retained for dormant entries; dormancy means the track
                      has no caller library membership, §6),
                      position INTEGER NOT NULL,
                      UNIQUE (playlist_id, position) DEFERRABLE INITIALLY DEFERRED,
                      INDEX (playlist_id, track_id),
                      INDEX (track_id) -- GC reference test + track-delete RI path
step_up_proofs        id UUID PK, user_id TEXT NOT NULL FK → users ON DELETE CASCADE,
                      session_id TEXT NOT NULL, action TEXT NOT NULL
                        ('delete-account'|'cancel-deletion'),
                      method TEXT NOT NULL ('passkey-uv'|'magic-link'),
                      token_hash TEXT NULL, -- magic-link only: SHA-256 hex of the
                        -- step-up link token, set at begin; NULL for passkey-uv
                      challenge_id TEXT NULL, -- passkey-uv only: WebAuthn challenge
                        -- id issued at begin; NULL for magic-link
                      CHECK ((method = 'magic-link') = (token_hash IS NOT NULL)),
                      CHECK ((method = 'passkey-uv') = (challenge_id IS NOT NULL)),
                      issued_at timestamptz NOT NULL,
                      expires_at timestamptz NOT NULL
                        CHECK (expires_at = issued_at + INTERVAL '15 minutes'),
                      verified_at timestamptz NULL, consumed_at timestamptz NULL,
                      attempts SMALLINT NOT NULL DEFAULT 0
                        CHECK (attempts >= 0 AND attempts <= 5),
                      partial UNIQUE (session_id, action)
                        WHERE consumed_at IS NULL
                      -- Action-bound single-use step-up (ADR 0006): begin runs in
                      -- one transaction that first retires any prior live row for
                      -- the same (session_id, action) — UPDATE ... SET
                      -- consumed_at = now() WHERE session_id = $s AND action = $a
                      -- AND consumed_at IS NULL (covers expired, abandoned, and
                      -- method-switch supersedes) — then inserts the new row, so
                      -- an expired proof never blocks re-begin. begin is
                      -- rate-limited to 5/hour per (session_id, action) and
                      -- complete to 10/15min per proof id; failed complete
                      -- tries increment attempts via the no-credential-term
                      -- UPDATE in the canonical predicate below, attempts
                      -- caps at 5, then the proof must be re-begun. The
                      -- consume key is always
                      -- the proof id returned from begin
                      -- (WHERE id = $1 AND ... in both ADRs).
                      -- begin issues the challenge/link with purpose
                      -- 'step-up:<action>:<proof_id>' and stores its token_hash /
                      -- challenge_id here. A new migration adds to both
                      -- magic_link_tokens and auth_challenges: purpose TEXT
                      -- NOT NULL DEFAULT 'login' CHECK (purpose IN
                      -- ('login','step-up')) plus step_up_proof_id UUID NULL
                      -- REFERENCES step_up_proofs(id) ON DELETE CASCADE, with
                      -- CHECK ((purpose = 'step-up') =
                      -- (step_up_proof_id IS NOT NULL)). Login issue paths
                      -- write purpose='login' with NULL proof id; begin writes
                      -- purpose='step-up' with the new proof id. The login
                      -- claim/assertion paths predicate purpose='login', so a
                      -- step-up token/challenge presented there matches zero
                      -- rows, returns the generic auth failure, creates no
                      -- session, and leaves the step-up credential unconsumed
                      -- for its own path. This is a table predicate, not a
                      -- route convention, so a route cannot erase the
                      -- distinction. sessions gains no column.
                      -- Canonical predicates (ADR 0006 references these and
                      -- restates them nowhere else): complete is
                      -- lock-then-verify in ONE transaction (a single UPDATE
                      -- whose WHERE requires the correct credential can never
                      -- increment attempts on a wrong guess, so the cap would
                      -- be unimplementable). (1) SELECT ... FOR UPDATE the
                      -- live row by id=$1 AND session_id=$session AND
                      -- action=$action AND verified_at IS NULL AND
                      -- consumed_at IS NULL AND expires_at > now(); zero rows
                      -- → 403 step_up_required. (2) If attempts >= 5 → 403
                      -- requiring re-begin (no further verify). (3) Verify by
                      -- method, inside the same locked transaction (a bare
                      -- challenge-id or token-hash equality alone never sets
                      -- verified_at for passkey-uv): for method='magic-link',
                      -- constant-time compare SHA-256 hex of the presented
                      -- token to the locked row's bound token_hash; for
                      -- method='passkey-uv', require ALL of: the assertion's
                      -- challenge equals the locked row's bound challenge_id,
                      -- rp_id and origin match the expected values, the
                      -- assertion signature verifies against a
                      -- webauthn_credentials.public_key row of the same user,
                      -- the user-verification (UV) flag is set, and
                      -- the presented counter passes the pinned compare-and-set
                      -- (no angle-bracket placeholders anywhere in this predicate):
                      -- accept iff the presented counter is strictly greater than
                      -- the stored counter (UPDATE webauthn_credentials SET
                      -- sign_count=$presented WHERE cred_id=$c AND user_id=$u
                      -- AND sign_count < $presented), OR the synced-credential
                      -- case stored=0 AND presented=0 (main
                      -- migrations/0002_auth_vault.sql:22 DEFAULT 0; some synced
                      -- passkeys never increment, so a stored 0 with a presented
                      -- 0 verifies WITHOUT advancing and without incrementing
                      -- attempts). Stored>0 with presented=0, or
                      -- presented<stored otherwise, fails verification and only
                      -- increments attempts. This follows main
                      -- workers/api/src/auth.rs, where
                      -- verify_and_consume_challenge is documented as a
                      -- lifecycle gate only and callers must still complete
                      -- credential signature verification — the Worker must
                      -- not treat a passing lifecycle gate alone as WebAuthn
                      -- authentication. On ANY verification failure run UPDATE
                      -- step_up_proofs SET attempts=LEAST(attempts+1,5) WHERE
                      -- id=$1 (NO credential term, so the failure increments)
                      -- and return 403; the 5th failure locks the proof.
                      -- (4) On match run UPDATE step_up_proofs SET
                      -- verified_at=now() WHERE id=$1 AND verified_at IS
                      -- NULL AND consumed_at IS NULL RETURNING together with
                      -- UPDATE magic_link_tokens SET used=TRUE WHERE
                      -- token_hash=$t AND purpose='step-up' AND
                      -- step_up_proof_id=$1 (or the challenge consume with the
                      -- same purpose+proof predicates). Complete therefore
                      -- never requires an already-set verified_at, and a login
                      -- credential (purpose='login', no bound hash/id) never
                      -- verifies a proof. DELETE /v1/account and POST
                      -- /v1/account/cancel-deletion carry the proof id as
                      -- {proof_id} in the JSON body; both consume atomically
                      -- via UPDATE step_up_proofs SET consumed_at=now()
                      -- WHERE id=$1 AND session_id=$session AND action=$action
                      -- AND verified_at IS NOT NULL AND consumed_at IS NULL
                      -- AND expires_at > now() RETURNING, with no credential
                      -- term (the credential was already spent by complete);
                      -- zero rows rejects.
delete_operations     id UUID PK, user_id TEXT NOT NULL FK → users ON DELETE RESTRICT,
                      scope TEXT NOT NULL ('account'|'library'|'playlist'),
                      container_id TEXT NULL, -- library scope: libraries.id
                        -- UUID as text; playlist scope: playlists.public_id
                        -- TEXT (22-char base64url); account scope: NULL.
                        -- TEXT because neither key is UUID-typed in the
                        -- retained 0003 shape (playlists.id is BIGSERIAL
                        -- internal, public_id is TEXT).
                      cursor JSONB NOT NULL DEFAULT '{}',
                      state TEXT NOT NULL DEFAULT 'pending'
                        CHECK (state IN ('scheduled','pending','running','failed','done')),
                      erase_after timestamptz NULL
                        CHECK ((scope='account') = (erase_after IS NOT NULL)),
                      heartbeat_at timestamptz NOT NULL DEFAULT now(),
                      consecutive_failures SMALLINT NOT NULL DEFAULT 0
                        CHECK (consecutive_failures >= 0),
                      last_error TEXT NULL,
                      started_at timestamptz NOT NULL,
                      CHECK ((scope='account') = (container_id IS NULL)),
                      partial UNIQUE (user_id) WHERE scope='account',
                      partial UNIQUE (user_id, scope, container_id)
                        WHERE scope IN ('library','playlist')
                      -- state/heartbeat/failures advance in the same transaction
                      -- as the cursor; GET /v1/operations/{id} is owner-scoped
                      -- (caller user_id must match) and reports scheduled/
                      -- pending/running/failed from these columns;
                      -- library/playlist 'done' rows
                      -- are retained 7 days then swept; account completion removes
                      -- all of that user's rows and confirms by email (0006).
                      -- Account rows are created 'scheduled' with
                      -- erase_after=requested_at+24h; library/playlist rows have
                      -- erase_after NULL. The hourly delete-sweep resumes only
                      -- rows with state IN ('pending','running','failed') whose
                      -- heartbeat_at is older than one hour; 'scheduled' rows are
                      -- never matched by that predicate. Erasure starts only via
                      -- UPDATE delete_operations SET state='running',
                      -- heartbeat_at=now() WHERE id=$1 AND state='scheduled'
                      -- AND erase_after <= now() RETURNING; the sweep issues this
                      -- conditional start (no 24h-sleeping Workflow with a stale
                      -- heartbeat). POST /v1/account/cancel-deletion wins the
                      -- boundary by the same compare-and-set (UPDATE ... WHERE
                      -- state='scheduled'; zero rows means erasure already
                      -- started, return 409): exactly one of cancel vs executor
                      -- start succeeds
play_event_outbox     event_id UUID PK, user_id FK, track_id FK,
                      played_at timestamptz NOT NULL, stream_seconds BIGINT NOT NULL,
                      cached_hit BOOLEAN, delivered_at NULL,
                      CHECK (stream_seconds >= 0),
                      INDEX (user_id, played_at), INDEX (track_id)
play_events           event_id UUID NOT NULL, user_id FK, track_id FK,
                      played_at timestamptz NOT NULL, stream_seconds BIGINT NOT NULL,
                      cached_hit BOOLEAN, PK (event_id, played_at),
                      CHECK (stream_seconds >= 0),
                      PARTITION BY RANGE (played_at), monthly,
                      PARTITIONED INDEX (user_id, played_at),
                      PARTITIONED INDEX (track_id)
deleted_billing_tombstones id UUID PK, stripe_customer_id TEXT NULL,
                      UNIQUE (stripe_customer_id) WHERE stripe_customer_id IS NOT NULL,
                      email_hmac TEXT NOT NULL, pepper_version INTEGER NOT NULL,
                      INDEX (pepper_version, email_hmac),
                      open_invoice_refs JSONB NOT NULL DEFAULT '[]',
                      debt_refs JSONB NOT NULL DEFAULT '[]', deleted_at timestamptz NOT NULL
                      -- no FK to users; skipped (no row) when stripe_customer_id
                      -- IS NULL and no invoice/debt history exists. email_hmac is
                      -- HMAC-SHA256 of the normalized email (trim, lowercase,
                      -- strip plus-tags) under the BILLING_EMAIL_PEPPER
                      -- versioned keyring (Worker secret: current_version plus at
                      -- most one previous_version with a version→key map, v1 at
                      -- launch; same shape as SUBSONIC_INDEX_PEPPER in rule 2).
                      -- Debt lookup tries every retained pepper version against
                      -- the composite (pepper_version, email_hmac) index. A
                      -- version is retired only after no tombstone row references
                      -- it within the 36-month retention; an HMAC cannot be
                      -- rehashed without the plaintext, so early retirement
                      -- would silently end debt matching for those rows.
                      -- Retained 36 months for invoice/debt
                      -- history, then deleted; the retention basis is
                      -- invoice/debt reconciliation as stated
                      -- here. The raw email/name remain only on the
                      -- retained remote Stripe customer, never in this table
```

The ingest job's payload is retained by the dispatch/queue path; a durable
operation/outbox must make DB acceptance and enqueue retryable without counting
a job twice. An accepted job is not evidence that normalized library tables
or media already exist.

Slice-1 precursor (`stream_play_ledger`, migration `0020`): per-play billed windows with
deterministic `play:{user}:{track}:{play}` idempotency keys (128/512/512 limits, alphabet
`[A-Za-z0-9_:-]`) and monthly `period_month` folds are the rule-5 monthly usage
authority directly (`SUM(user, period_month)`); there is no daily fold table. Play-key binding, zero-row `SELECT` + classify (exact redelivery
vs conflict), and the shared key vectors live in `workers/api/src/ledger.rs` with the stream
worker's `derive_play_idempotency_key`. The precursor's `ledger_insert_statement` is a rule-3
fenced writer: `SELECT ... FROM (SELECT id FROM users WHERE id = $2 AND deleting_at IS NULL
FOR SHARE) AS writer_fence`, with zero-row disambiguation through the fence probe
(`classify_fenced_replay`: no stored row + closed fence is the typed `account_deleting`).

### ERD (logical relationships; actual FKs as above)

```text
users ──< webauthn_credentials / magic_link_tokens / sessions
users ──1 provider_vaults (existing applied schema; legacy — purge migration, 2026-11-03 revision)
users ──< auth_challenges / audit_log (logical ownership)
invite_codes ──< users (invite_code_hash, logical reference)
users ──1 billing_accounts ──< billing_operations
users ──< subscriptions >── plans ──< plan_prices
users ──< subsonic_credentials
pool_providers (service-owned, ADR 0014; no user FK) ──< ingest/stream attribution
users ──< ingest_jobs / play_event_outbox / play_events / delete_operations
users ──< libraries ──< library_tracks >── tracks >── releases >── artists
tracks ──1 track_sources (curated, service-owned)
tracks ──< track_media (global) >── cache_objects
releases ──< release_art >── cache_objects
users ──< playlists ──< playlist_tracks >── tracks
```

## Key rules

### 1. Encrypted payloads have a versioned, authenticated envelope

Existing `provider_vaults` is **legacy envelope v1** with exact AAD already used
by `workers/api/src/vault.rs`: wrap `v1|dek|{user_id}|{kek_version}` and payload
`v1|vault|{user_id}`. Preserve its TEXT/base64url fields and decoding. A later
migration must read that format explicitly; merely changing AAD breaks decrypt.

Each **new** encrypted field has the following six companion columns (replace
`prefix` with `creds`, `api_key`, `token`, or `nzb_ref` from the target table):

```text
prefix_envelope_version SMALLINT  -- 2 for this new field format
prefix_kek_version INTEGER        -- exact wrapping-key version, not "latest"
prefix_dek_wrapped_nonce BYTEA    -- 12 bytes
prefix_dek_wrapped BYTEA          -- AES-256-GCM wrapped 32-byte random DEK + tag
prefix_payload_nonce BYTEA        -- 12 bytes
prefix_payload_format SMALLINT   -- plaintext schema/version
```

The named `*_encrypted` BYTEA column stores payload ciphertext plus its GCM tag.
Use a fresh per-field 32-byte DEK and fresh 12-byte nonces. For mandatory fields
all companions are NOT NULL; for optional fields a CHECK requires **all present
or all NULL**. `token_*` is present exactly when `auth_mode` includes `token`.

AAD uses one canonical length-prefixed encoding (not ambiguous delimiter joins):

- Payload: `(domain="nntune-envelope-v2", purpose="payload", table, field,
  owner_scope, row_key, envelope_version, payload_format)`.
- DEK wrap: the same tuple with `purpose="dek"`, plus `kek_version`.

`owner_scope` is the exact user id for a user-owned row, or an explicit tagged
service scope for a service-owned row (the pool account id for a pool
credential, ADR 0008; the tagged curated-source scope for a `track_sources`
row; the legacy tagged global scope for a NULL-owner indexer); `row_key` is
the row id, or `track_id` for a curated source. (Applied per-user source rows
used `owner_scope` = user id and `row_key` = `(user_id, track_id)`; those
payloads are retired by the forward migration, never re-bound — see the
2026-11-03 revision table.) Build expected AAD from the row being read, not a
stored unauthenticated claim. Cross-user, cross-row, cross-scope and
cross-field substitution must fail. Payload AAD
intentionally excludes `kek_version`: authorized rewrap changes **only**
`prefix_kek_version`, `prefix_dek_wrapped` and `prefix_dek_wrapped_nonce` atomically.
`prefix_envelope_version`, `prefix_payload_format`, payload nonce and ciphertext
remain unchanged. A format migration is not a KEK rewrap.

Decrypt selects the exact KEK version from the secret keyring; unknown versions
fail closed. Rewrap uses compare-and-swap on the old row's KEK version, wrapped
DEK and wrap nonce so it cannot overwrite a concurrent credential update. Any
payload replacement creates a fresh DEK/envelope, including new wrap values.
Keep the previous KEK until
all live rows and retained backups have a verified decrypt/restore path. Any
actual rotation/retirement needs its existing security authorization and no-downtime
procedure; this ADR performs or approves no credential mutation.

### 2. Subsonic credential lookup and pepper lifecycle

Default `auth_mode='apikey'` stores HMAC-SHA256(apiKey) under the current
`SUBSONIC_INDEX_PEPPER` version, with `pepper_version`. That Worker secret is a
**versioned keyring**, not a single replace-in-place pepper: its structured value
contains `current_version`, optional `previous_version`, and the corresponding
version→key map. At most those two versions are loaded; key material stays in
Worker secrets, never ordinary config or SQL. Validate both referenced entries
before deploying a transition. Generate 256-bit CSPRNG keys server-side (128 bits
is the minimum entropy floor), show once, never store plaintext. Requests carry
`apiKey` **without `u`**. Bare SHA-256 is not the target.

During an authorized pepper transition, try at most current and previous
version/digest pairs against the composite unique index. On an old-version match,
compare-and-swap its HMAC/version to current using the presented key. **A stored
HMAC cannot be migrated without plaintext.** Retire an old pepper only when no
unrevoked credentials still use it; dormant clients must authenticate/migrate
or explicitly reissue their credentials through an authenticated flow first.
No time-based silent retirement that locks them out, and no plaintext recovery.
Do not start another transition while an older supported version remains.

The opt-in `t`/`s` form needs a reversible secret. Look up the generated non-PII
`subsonic_username` (never email), unwrap exactly that row's versioned token
envelope, and verify `md5(secret + salt)`. CHECK constraints require HMAC/version
for `apikey`/`both`, token envelope for `token`/`both`, and forbid unintended
extra credential material. `both` uses independently generated API-key and token
secrets, never a reversible copy of the HMAC-indexed API key. Scope, revocation
and rate limits apply before handler access. These credentials do not authenticate
native REST (ADR 0006).

### 3. Library, source and byte ownership have distinct writers

- **API accept transaction:** `ingest_jobs` (the daily count derives from
  accepted rows), idempotent on
  `(user_id, idempotency_key)`; enqueue via a retryable outbox/dispatch contract.
- **Ingest `write` stage, after `match`:** normalized tracks, membership and
  encrypted `track_sources` in one transaction. Preserve an ordered per-track
  segment manifest or recoverable NZB with file/track selection. A short-lived
  URL or the existing 30-day `INGEST_PAYLOADS` KV entry is not a lifetime source.
  Unmatched tracks have local ids and NULL MBIDs. This stage writes no media hash;
  it also inserts idempotent `release_art` source descriptors with NULL cache
  pointers, then checkpoints a continuation to the post-write art stage (ADR 0003).
- **Post-write `art` stage / cover-art cache refill:** acquire/validate art and put
  R2 bytes outside SQL, then publish the cache pointer in a short transaction
  (ADR 0003). Art is authorized by library membership, not audio grants.
- **Cache fill (ADR 0013), after a pool fetch and full hash verification:**
  `cache_objects` and the global `track_media` mapping, published under the
  per-hash serialization. (Replaces the BYOP-era stream-worker writer that
  published per-user `track_media` + `user_cache_grants` after an
  own-provider fetch; the stream worker itself writes no media rows.)
  Refresh `track_media.last_served_at` on serve.

Audio eviction removes global mappings, then unreferenced objects (ADR 0013
watermark eviction); it never removes curated sources. Removing a track from
a user's libraries or playlists removes only that user's membership/entry
rows — never the curated `track_sources` row, the global mapping or other
users' access. Curated sources are deleted only by catalogue lifecycle
decisions (track/catalogue removal), serialized per `track_id` against
concurrent ingest replacement; membership churn cannot lose a source. For a local release, every source
insert/delete/replace and every membership change takes the release serializer
first (ADR 0003), computes the selected art source (lowest track id among
current member tracks with `embedded_art_selector`) before and after inside
that lock, and in that same transaction clears `release_art.content_hash`,
`last_served_at`, `retry_after`, `last_failure`, `transient_failures` and
advances `updated_at` only when the selection changed. A mutation that leaves
the same selected source — for example removing one of several member tracks
while the lowest-track-id art source remains, including via final-reference
cleanup — leaves the pointer intact; removing/replacing the selected source
clears it. Do not keep serving old artwork after its source is gone.

Deleting a library, playlist, or account is an explicit fenced, resumable batched
procedure, never a bare FK cascade. The schema adds nullable `deleting_at` to
`users`, `libraries`, and `playlists`, plus `delete_operations` with a durable
batch cursor. Entry points are declared in ADR 0006: `DELETE /v1/account`,
`DELETE /v1/libraries/{id}` and `DELETE /v1/playlists/{id}` each return `202`
with an operation id; `GET /v1/operations/{operation_id}` reports its state.
The executor is the `delete` Workflow (Queues/Workflows, Containers-eligible
batch worker): it advances the persisted cursor in bounded batches, retries a
failed batch with backoff, alerts after three consecutive failures, and an hourly
`delete-sweep` job resumes operations with `state IN
('pending','running','failed')` whose `heartbeat_at` is older than one hour
(same pattern as the ADR 0005 `billing-reconcile`); rows in `scheduled` state
are excluded from that predicate and start only through the conditional
`erase_after <= now()` UPDATE above. Starting a scoped
delete atomically marks the relevant row and inserts its operation; the cursor
records the last completed key and advances in the same transaction as each
batch, together with `state`, `heartbeat_at`, `consecutive_failures` and
`last_error`. The delete cursor keys on indexed access paths only: `(user_id,
played_at, event_id)` for `play_events`/`play_event_outbox` via their
`(user_id, played_at)` indexes; `(library_id, track_id)` via
`libraries(user_id)` for membership batches; `(playlist_id, entry_id UUID)`
for playlist-entry batches; `track_id`
via the `library_tracks(track_id)`, `playlist_tracks(track_id)`,
`track_sources(track_id)` and `track_media(track_id)` indexes for the GC
reference test and every `DELETE FROM tracks` RI check;
`(source_job_id)` on `track_sources`/`track_media` for every `DELETE FROM
ingest_jobs` RI check; `(content_hash)` on `track_media`
and partial `release_art` for the sweep step-5 mark test;
and `local_job_id` for
owner-local catalog rows during account erasure (while the job rows still
exist), and the unique `local_key` indexes under a `local_key IS NOT NULL`
presence test for periodic local-catalog GC enumeration (contents never
parsed; that path is unaffected by provenance nulling). A repeat DELETE of the same account/container is
idempotent: while its operation row exists the API returns the existing
operation id with `202`, not a unique violation or a fence `409`. A crash
resumes that operation via the executor or the sweep, never only via a user
retry. A completed library/playlist operation marks its row `done` and removes
the container in one transaction; `done` rows are retained 7 days for status
reads, then swept. Account completion removes **all** of that user's
`delete_operations` rows (including in-flight scoped operations, which the
account sweep supersedes and cancels) and the user in one transaction, so no
`ON DELETE RESTRICT` operation row can block the final `DELETE FROM users`;
the erased account learns the result from the confirmation email (ADR 0006),
and a later `GET /v1/operations/{id}` for it is `404`.

Every writer that can create or restore user-owned state takes, before its
writes unless noted below,
`SELECT ... FOR SHARE` on the user's `users` row and rejects a non-NULL
`deleting_at`; library/playlist mutations also take `FOR SHARE` on the target
container and reject its marker. This includes ingest `write`, membership and
playlist edits/restores, play-event/outbox writes, and art descriptor/pointer
publication. (Global `track_media` publication by cache fill is service work,
not user-owned state, and is not fenced by a user's deletion marker.) The delete
executor's own billing reconcile (account gate below) and its cursor/state
writes are exempt from this fence. The auth/session writers needed to
cancel during grace — new `sessions` login rows,
`magic_link_tokens` issue/consume, `auth_challenges` challenge/assertion,
`webauthn_credentials.sign_count` updates, the `step_up_proofs` begin/verify/
consume writes, `audit_log` writes, session rotation, and
`POST /v1/account/step-up/begin`, `POST /v1/account/step-up/complete`, and
`POST /v1/account/cancel-deletion` — are exempt ONLY while the account
operation is in `state = 'scheduled'` (the only state where cancel-deletion
can win the compare-and-set). Once the operation is `running` (erasure
started) those writers are fenced like any other: they take `FOR SHARE` on
the users row and see the started operation. Authenticated calls
(session-cookie requests: step-up begin/complete, cancel-deletion, rotation,
and session-bound challenge/assertion writes) fail closed with the typed `409
account_deleting` plus operation id. Unauthenticated calls (magic-link issue,
sessionless login claim, sessionless challenge creation) on a fenced account
return the exact generic response used for an unknown account (magic-link
issue: the same "check your email" 200 with no link sent; claim/assertion: the
same generic auth failure), write no token, challenge, session, or real-user
audit row, and match the unknown-account path in status, body, and timing
class; no new login, step-up, or real-user audit row can be created after that
point.
all other billing/subscription writers and every data writer
remain fenced once `deleting_at` is set. A fenced
writer fails closed with native `409 Conflict` carrying
`code: account_deleting` (or `container_deleting`), the blocking
`operation_id`, and a `retry_after` hint; it never queues behind the delete.
Deletion sets the corresponding marker with an
UPDATE (conflicting with writer locks), waiting for already-started writers; no
writer can pass a marker check and commit after the marker. Publication holds
these locks through its inserts, except request-fulfilment publication, which
takes the user lock after its inserts and holds it to commit: its transaction
runs far from the database, and that account's play starts wait on the row. A
marker set meanwhile still refuses the publication. Stream hash serialization and the release
serializer remain additional locks, not substitutes for the user/container
fence. Re-enumerate memberships and entries under the relevant serializers
until empty before deleting containers or the user's ingest-job records; the
fence prevents late writes from repopulating any of them. FKs on `library_tracks`/`playlist_tracks`
remain RESTRICT/non-cascading.

For library/playlist batches, enumerate affected pairs and local release ids,
take serializers in ascending release id, then `(user_id, track_id)`, then hash
order (release-then-hash per ADR 0003). In each transaction, delete the target
membership/entry rows only — global `track_media`, curated sources and cache
objects are catalogue data and survive (2026-11-03 revision) — and
conditionally invalidate local
`release_art` only when its selected source changes. Re-enumerate until the
container is empty before removing its marker/container; the persisted cursor is
a resume hint, not authority to skip rechecking.

Account deletion first marks `users.deleting_at` and records the operation as
`scheduled` with `erase_after = requested_at + 24h`. For accounts the erasure
executor starts only after the 24-hour cancellable grace window in ADR 0006
via the conditional `state='scheduled' AND erase_after <= now()` UPDATE; the
hourly sweep's heartbeat-staleness resume never matches `scheduled` rows, so a
sweep at +1h does not start erasure. Cancel during grace requires a fresh login
and step-up when the session has lapsed (ADR 0006; sessions keep their existing
one-day absolute cap from ADR 0008 and are not extended by the grace window);
the sweep deletes sessions only when erasure begins.
Enumerate the user's own `ingest_jobs` and their `local_job_id` owner index
before deleting jobs; this indexed owner path (not `local_key` parsing) drives
the erasure-time local catalog cleanup, independent of current
memberships/sources. It is an erasure-time path only: referenced rows that
survive this sweep keep living with `local_job_id` nulled (below), and their
later collection is the periodic GC's job, on the `local_key`-presence path
that does not depend on the deleted job. In batches
keyed on the `(user_id, played_at)` event indexes remove `play_event_outbox`,
the user's monthly `play_events` and `stream_play_ledger` rows
before deleting referenced tracks or the user; account
erasure is the first explicit exception to append-only event retention
(rule 5). Then remove playlist entries and
library memberships. Global media mappings, curated sources and cache
objects are not user data and are never removed by account erasure. The
owner-indexed local sweep removes only collectible catalogue rows and
`release_art` descriptors under the release serializer: no library/playlist
references AND no retained curated source, as defined by the catalogue-lifecycle
predicate below. Lack of user references alone never retires catalogue content.
Billing is deleted only after remote termination is gated. The gate runs under
the same per-user serialized reconcile as ADR 0005 (exempt from the fence
above): first resolve every unresolved `billing_operations` row for the user,
then list ALL non-terminal remote subscriptions for the stored customer id
(never only the locally known row), cancel each immediately — not at period
end — with the pinned delete-cancel contract (`DELETE
/v1/subscriptions/{id}` with `prorate=false`, `invoice_now=true`,
`cancellation_details[comment]=account_deletion` as the deletion marker
(`reason` is response-only, never sent); no refund in this step;
ADR 0005; `proration_behavior=none` belongs only to the update call).
Cancelling stops automatic collection of open finalized invoices, so the gate
leaves them uncollected and records their refs in the tombstone's
`open_invoice_refs`/`debt_refs` for out-of-band reconciliation (no silent
retry, no recreation of the user). Confirm every one
reached terminal status (`canceled`/`incomplete_expired`) remotely and
persisted locally before any billing row is deleted. Then copy a minimal
tombstone into `deleted_billing_tombstones` (`stripe_customer_id` when
non-NULL, `email_hmac`, open invoice/debt
refs; skipped only when there is no customer id and no invoice/debt history)
before deleting local billing operations/subscriptions/accounts. The Stripe
customer is retained remotely for invoice/debt history, never deleted with the
account; a webhook for an unknown or tombstoned customer that still shows a
live remote subscription cancels it immediately and alerts, otherwise it
reconciles debt without recreating a user and alerts. This preserves the
rule 4 ban on freeing a slot while remote billing can still collect.
Before removing ingest jobs, account erasure must also respect the durable
originals ledger: applied `0034_admin_ingest.sql` makes
`ingest_originals.job_id` a restrictive FK. These accepted raw NZB originals
are service-owned and have no expiry; deleting the uploading admin is not an
original-deletion operation. The required forward migration drops that FK,
retaining `job_id` as the immutable TEXT primary key and original envelope
AAD input, together with the content hash and all envelope/format/KEK fields.
Original AAD is content-hash/job-bound, not user-bound
(`workers/api/src/admin_ingest.rs::aad_v2`); neither key nor ciphertext is
rewritten, re-sealed or rebound when the job goes away. Store-level retention,
any future authorized original lookup and explicit admin deletion must use
this retained identity without requiring a live job; no original-read endpoint
is introduced here and no account-erasure path deletes originals. This
detachment and store/delete alignment must land before the job-erasure contract can
succeed; provenance nulling alone does not fix the applied originals FK.
This ADR changes no applied SQL and claims no current erasure implementation.
Then remove ingest jobs — FK-safe in the target only after the originals
FK conversion and the catalogue provenance conversions below:
`track_sources.source_job_id`, `track_media.source_job_id` and
`artists`/`releases.local_job_id` are nullable `ON DELETE SET NULL` in the
target schema (the forward migration that curates sources and globalizes
media also converts these FKs from the applied `NOT NULL ... ON DELETE
RESTRICT`, rebuilds the `track_media` PK without `source_job_id`, drops
the `local_job_id` NOT-NULL-when-`local_key` invariant, and backfills
`accepted_seq` onto every curated source and global media mapping from its
ingesting job — total, never guessed, because those applied RESTRICT FKs
mean the job row still exists for every such row at migration time. The
job seqs that backfill copies are themselves assigned by the same
migration, in `(accepted_at, id)` order, before the identity sequence
takes over: adding a `GENERATED ALWAYS AS IDENTITY` column numbers
pre-existing rows in unspecified (scan) order, so the migration never
copies that numbering — it adds `accepted_seq` as a plain column, fills
it with `ROW_NUMBER() OVER (ORDER BY accepted_at, id)`, converts it to
`GENERATED ALWAYS AS IDENTITY` with the sequence restarted above the
maximum assigned value, and only then copies seq onto `track_sources`/
`track_media`. `(accepted_at, id)` is used once, as the best available
reconstruction of pre-migration acceptance order; for every row admitted
after the migration, `accepted_seq` alone is the ordering truth (§6)),
so surviving curated
sources, global mappings and referenced local catalogue rows keep living
with provenance nulled and erasure never fails with 23503. The persisted
`accepted_seq` copies are plain NOT NULL values, not FKs, and are never
nulled, so source replacement ordering and the serving match (§6) survive
the job's deletion unchanged.

Before rebuilding `track_media` with PK `(track_id, content_hash)`, the forward
migration must reduce collisions permitted by the applied per-user/per-job
key (`0022_library_artifacts.sql`). First establish the fresh service-curated
source and its persisted `accepted_seq`; legacy user-bound source ciphertext
is deleted, never promoted or rebound (revision table above). A legacy media
row is not service provenance merely because its track/hash or job seq
matches: only bytes reverified by the service against that current curated
source may yield a global mapping, carrying that source's `accepted_seq`.
Remove mappings with absent sources, stale seqs or unverified provenance.
A current curated source without an eligible mapping takes the pool
miss/refill path; without a curated source the track remains unavailable.
For each eligible
`(track_id, content_hash)` group, retain greatest `verified_at`, then ascending
legacy `source_job_id`, then ascending legacy `user_id` (bytewise ordering)
as the total tie-break while those columns still exist. Copy the winner's
complete media metadata and current-source seq; never combine fields from
different candidates. Only after this reduction remove legacy key columns and
create the new PK. Dropping mappings is not physical object deletion: retain
objects referenced elsewhere and use ADR 0013's serialized orphan recheck.
Recheck current-source seq under the same source conflict lock at publication;
concurrent replacement retires stale mappings exactly as in §6. Thus a key
collision cannot pick an arbitrary user's row or revive a superseded source.

Also remove empty library/playlist containers, the legacy vault row (credential
purge), Subsonic
credentials, sessions, magic-link/WebAuthn rows and other user-FK children;
then, in the same transaction as the final `DELETE FROM users` after taking
`SELECT ... FOR UPDATE` on the users row (auth writers hold `FOR SHARE`, so
they serialize against it), `DELETE FROM auth_challenges WHERE user_id=$1`
(via the additive index)
and pseudonymize `audit_log` rows for that `user_id` to the fixed sentinels
(`user_id='deleted'`, `source_ip='redacted'`, satisfying the migration's
`NOT NULL` constraints — never NULL), excluding the final deletion row by id:
first insert the retained row with `user_id='deleted'`,
`action='account_deleted:<operation_id>'`, `source_ip='redacted'`,
`ok=TRUE`, `at=<completion time>`, then run `UPDATE audit_log SET
user_id='deleted', source_ip='redacted' WHERE user_id=$1` (which no longer
matches the already-sentinel final row). A session-authenticated call that
lands during `running` therefore fails `409 account_deleting` before writing,
while an unauthenticated magic-link issue/claim or challenge call gets the
generic unknown-account response with nothing written, and no real-user
audit/challenge row can appear after these statements. The final row is retained 13 months,
then swept by the daily `audit-retention-sweep` (`DELETE FROM audit_log WHERE
action LIKE 'account_deleted:%' AND at < now-13mo`, via a partial index on
`(action, at)` for that prefix) — no user-keyed audit/challenge row
survives except that one retained deletion event; remove **all** of that
user's `delete_operations` rows and, last, the account operation and user.
Honor each actual FK in the migration manifest's order; do
not rely on cascade. The job ids and `local_job_id` values remain available until
the erasure-time local sweep completes. Periodic local-catalog GC is not
owner- or job-keyed: it enumerates local artist/release rows by
`local_key IS NOT NULL` on the unique `artists.local_key` /
`releases.local_key` indexes — a presence test only; `local_key` contents are
never parsed — reaching their tracks via `release_id`. Enumeration is not
permission to delete. A local track is collectible only when it has no
library/playlist references AND no retained curated source. A curated source
pins its track even at zero memberships; neither account erasure nor periodic
GC infers a catalogue-retirement decision from membership churn. A separate
explicit catalogue-lifecycle removal, serialized against ingest replacement,
may retire that source/track after rechecking all references; this is not
cache eviction (ADR 0013). Empty local release/artist rows are collectible
only after all their tracks and other FK children have been retired.
Because that enumeration never touches
`local_job_id`, a local row whose provenance an ingesting admin's erasure
nulled is enumerated exactly like one whose job still exists; the partial
`local_job_id` indexes serve only the erasure-time sweep above, while the
job rows exist (new local writes populate both `local_key` and
`local_job_id`, backfilled once). Per-track event erasure
is the second explicit exception to append-only: for collectible tracks, or
tracks explicitly selected for catalogue-lifecycle removal, each batch holds
the release serializer then the track/source conflict lock and rechecks all
references. In the same transaction it invalidates selected-art pointers,
removes the retiring tracks' `track_media` mappings and (only for explicit
catalogue retirement) `track_sources`, removes popularity/other track-FK
children and that batch's `play_event_outbox`/`play_events` rows (using the
`(track_id)` indexes), then deletes tracks, empty release-art descriptors,
releases and artists in FK order. Physical cache-object deletion follows
ADR 0013's separate per-hash serialized reference recheck. Periodic GC skips
a source-pinned track rather than deleting its source to make it collectible;
no track delete relies on a cascade or leaves a restrictive child behind.
Local-track
consolidation remaps `play_event_outbox`/`play_events` (plus memberships,
playlists and sources) to the surviving track before retiring a duplicate.
This covers rows orphaned by earlier final-membership removal, rows orphaned
only after an ingesting admin's erasure nulled their provenance, and
interrupted account deletion; the erasure-time local sweep still runs
before those job rows are deleted. Curated `track_sources` rows are catalogue data: periodic GC never
removes one for lacking library/playlist references (that BYOP-era
reconciliation is retired); a source is removed only with its track under
catalogue lifecycle. A curated source is fetch data, not read/stream
authorization: dormant entries still fail the library gate, and serving
always requires authentication, active entitlement and catalogue
availability even when an object hash or track id is known (ADR 0013).
Cache occupancy is the single global gauge of ADR 0013
(`SUM(byte_size)` over audio objects referenced by `track_media` against
`popcache.cap_bytes`), never a per-user sum; artwork uses the separate
lifecycle restated in ADR 0013.

### 4. Subscription slots are not the same as entitlement

ADR 0005 defines the full creation/plan-change/reconciliation contract. There is
**no provisional NULL-id subscription**. API-response and webhook reconciliation
use the same real Stripe id; the first purchase creates the subscription via
Stripe Checkout, and a paid plan change updates that same subscription/item.
`billing_operations` prevents concurrent creates and preserves retry identity.
`billing_webhook_events` makes duplicate delivery processing idempotent.

Store Stripe statuses verbatim: `incomplete`, `incomplete_expired`,
`active`, `past_due`, `canceled`, `unpaid`, `paused`, and any unknown provider
status. The five nonterminal known statuses
reserve the partial-unique user slot; only confirmed `canceled` and
`incomplete_expired` release it. A Stripe-reported `trialing` is an unknown
status here: stored verbatim, fail-closed, and not slot-reserving. There is
no local `expired` shortcut that frees
a slot while a remote subscription can still bill.

Entitlement is derived from the single row:

- `active AND plan_id != 'free'` → the confirmed paid plan while
  `paid_through_at > now()`, **or** while `cancel_at_period_end=false` and
  `now() < paid_through_at + interval '3 hours'`. The latter is the fixed
  `RENEWAL_SETTLEMENT_ALLOWANCE`, covering Stripe's normal draft/charge window
  and webhook delay, not evidence of payment. It requires a non-NULL previously
  paid end, never advances it and cannot slide on a retry. An `active` free
  subscription has no entitlement. Scheduled cancellation gets no allowance.
- `past_due` with a previous paid plan → that plan while `paid_through_at > now()`
  (including a failed mid-period upgrade), or with `grace_until > now()` during
  the fixed seven-day **renewal-only** grace. No grace for first payment.
- Anything else → no entitlement. `users` has no plan column.

The API's hourly `billing-reconcile` job handles elapsed grace without a webhook;
the new-purchase path runs the same reconciliation inline. Both confirm remote
termination before replacement. Timestamp predicates cut access immediately even
if the job is delayed. `cancel_at_period_end` on a still-active paid subscription
is not terminal cancellation.

### 5. Flows, gauges and partitions

`play_events` is append-only for normal operation and monthly-partitioned, with exactly two deletion exceptions, both defined in rule 3: (a) account erasure, which deletes that user's outbox and event rows before deleting tracks/users; (b) periodic local-catalog GC per-track erasure (enumerated by `local_key` presence, rule 3), which deletes only the orphan track ids' outbox/event rows in the same batch transaction before deleting those tracks, plus consolidation remap of outbox/events to the surviving track. Other retention/drop policy requires its own approved operation, not this ADR. Partition maintenance creates future partitions and alerts if one is missing; no silent dropped writes.
The stream writer generates each `event_id` and its exact UTC `played_at` **once
before dispatch**, committing the immutable event to `play_event_outbox`.
An outbox dispatcher retries undelivered rows; it sets `delivered_at` only after
the event/ledger transaction commits. Queue/Worker retries reuse both and the
same payload; never regenerate
`played_at=now()` on delivery. Each event carries an **incremental**, non-overlapping
number of seconds, not a cumulative playback total. Split events at UTC midnight
so each belongs to one daily/monthly cap period. The composite PK includes the
partition key as PostgreSQL requires; `UNIQUE(event_id)` alone is invalid here.

**No asynchronous rollup or independent checkpoint, and no daily fold
table.** Monthly stream usage is the direct indexed
`SUM(user, period_month)` over the per-play `stream_play_ledger` windows —
the single authority (ADR 0004). Event inserts stay idempotent
(`INSERT INTO play_events ... ON CONFLICT (event_id, played_at) DO NOTHING`),
so duplicate delivery adds zero. Commit
before acknowledging delivery. A crash before commit
rolls back; a crash after commit redelivers as a no-op. A
missing partition or ledger error aborts and leaves the event retryable.
The committed event row is the durable dedupe receipt; no undefined checkpoint
table is needed. Producers must reject attempts to reuse an identity for a changed
payload. Retention must preserve receipts through the approved replay horizon;
do not replay dropped partitions into the live ledger without a separate rebuild.

Ingest counts derive at read time from today's accepted `ingest_jobs` rows.
Only stream seconds sum for a monthly cap.
Cache occupancy is ADR 0013's single global gauge, never a per-user flow or
gauge; concurrent streams take the same one-per-user stream lease on every
plan (ADR 0004). Library membership is not a plan cap. Analytics Engine is
observability only. Duplicate queue delivery must not increment any flow twice.
Acceptance must cover concurrent duplicate delivery, crash before/after commit,
missing partitions, concurrent ingest accepts (each counted
once), and midnight/month boundaries. These are required implementation tests, not
executed DB tests in this docs PR.

Sources: PostgreSQL [partitioned unique constraints](https://www.postgresql.org/docs/current/ddl-partitioning.html#DDL-PARTITIONING-DECLARATIVE-LIMITATIONS)
and [INSERT / ON CONFLICT / RETURNING](https://www.postgresql.org/docs/current/sql-insert.html),
checked 2026-10-15. `RETURNING` includes only successfully inserted/updated rows.

### 6. Catalog identity and playlist entries

The global catalog represents release-track occurrences, **not** one row per
recording. `artists.mbid` is an MB **artist** id; `releases.mbid` is an MB
**release** id, not release-group id; `tracks.mbid` is an MB **recording** id.
A recording may occur on multiple releases or twice on one release, so its MBID
is deliberately not unique. A track's canonical key is
`(release_id, medium_no, track_no)`: both integers are 1-based ordinal positions,
not display labels such as `A1`. This distinguishes multidisc tracks and repeated
recordings. MusicBrainz describes a track as a recording's occurrence on a
particular release/medium ([track definition](https://musicbrainz.org/doc/Track)).

The currently merged MB mirror has only one nullable `release_mbid` and nullable
`track_no` on `mb_recording`; it does not represent per-release occurrences or
medium positions. A NULL mirror `track_no` is unknown, never an implicit 1.
**Only the MB worker's trusted mirror projection may authorize a global release
and track occurrence.** It must supply `(release_mbid, medium_no, track_no,
recording_mbid)` and the associated MB artist/release/track metadata. File tags,
NZBs, indexer results and manifest claims are untrusted hints, never authority to
create a shared position. `match` must resolve an unambiguous occurrence in that
projection and verify any claimed recording MBID against it; a release MBID alone
is insufficient. Shared artist names, release titles and track titles/durations
come from that MusicBrainz projection, **never tenant file tags**. Unknown MB
metadata stays NULL where allowed; it is not filled from tenant metadata. This
preserves MusicBrainz's distinction between a release track and its recording.
Until both the manifest producer below and the mirror occurrence projection ship,
all normalized catalog writes are local; the existing flat recording array is
not an occurrence match. Keep any known release ID only as `release_mbid_hint`.

**Accepted audio manifest (target contract, not present on inspected main).** Add
a tag/fingerprint subphase at the start of Workflow `match` / `JobState::Matching`,
after verification/repair but **before occurrence matching**. This producer writes
`accepted_audio_manifest_v1` into an extended durable `JobCheckpoint` before any
MB lookup. No existing `tag` step or `Tagging` state is implied. "Accepted" means
structurally validated and frozen, not trusted catalog metadata. It contains the
authenticated `job_id`/`user_id`, a version, and an ordered entry per selected audio
file. Each entry carries:

- `audio_ordinal`: unique, contiguous, 1-based over **selected audio files only**;
  PAR2, NFO and other non-audio files never consume an ordinal.
- `source_selector`: exact NZB file/ordered segments, plus archive-member/audio
  selection where applicable, sufficient to reconstruct that audio file later.
- Optional `embedded_art_selector`: tag container, picture-block ordinal and
  declared MIME type within that selected audio file, frozen by the tag producer.
  While those bytes are already in hand the producer also extracts the indicated
  picture, validates it (JPEG/PNG/WebP, at most 5 MiB and 16 megapixels per ADR
  0003), stages the validated bytes in the environment art bucket keyed by
  content hash (R2 PUT outside SQL; an unreferenced staged object is removed by
  the 24-hour orphan sweep), and checkpoints only `(audio_ordinal,
  content_hash, byte_size, mime)` per entry, deduplicated by hash so one shared
  album cover checkpoints once. No image bytes and no tag-header snapshot are
  stored in the `JobCheckpoint` (Workers KV 25 MiB value / 1 MiB Workflow
  step-result limits). The producer fetches at most an 8 MiB tag-header prefix
  per audio file and at most 32 MiB total per job for this extraction; a file
  that cannot yield its picture within the per-file cap is recorded as
  no-embedded-art. Copy the content hash with `source_selector` into the
  encrypted lifetime `track_sources` payload. It locates bytes for later
  validation, never an arbitrary URL or grant.
- Separate job-local `artist_group_ref` and `release_group_ref`, so one artist can
  span several releases. Each release group refers to one artist group in this
  model. These are catalog grouping references, **not NZB `<group>` newsgroups**.
- Optional claimed artist/release/recording MBIDs, disc and track numbers, file
  tags/fingerprint results, and the frozen local position derived below. All
  claims remain hints even when syntactically valid.

The producer orders audio selections by original NZB file order, then archive
member path in bytewise order and audio-selection index, assigns ordinals once,
and freezes grouping and selection with them. Grouping is job-local only (the
local key embeds the job id, so it cannot merge another tenant's rows); MBIDs are
the stronger signal, normalized text is the fallback. Apply grouping in this order:

1. Across the **whole job**, entries with the same syntactically valid non-NULL
   claimed release MBID form one release group, regardless of differing or absent
   album-title tags. Different release MBIDs never merge just because titles match.
   The artist group key is the claimed album-artist MBID when present, else the
   claimed track-artist MBID. If those artist keys differ within a release-MBID
   group, put that release under the job-local Various-Artists holder; per-track
   credits remain in the manifest tags, not normalized artist rows. Missing artist
   keys use the text/dominant-artist rule below within that release group, without
   splitting the release. A release MBID is still only a local grouping hint until
   the trusted mirror resolves an occurrence.
2. Only entries **without a release MBID** enter text grouping. Here **candidate
   set** means entries sharing one nonempty normalized album-title text within
   `(user_id, job_id)`. Partition those entries by title, so album X by A and album
   Y by B group independently. Never attach a missing-MBID entry to an MBID group
   by title alone. Normalization is trim, case-fold and collapse internal whitespace.
   Group by normalized (album-artist text, album-title text); album-artist text
   means albumartist/TPE2 when present, else a single common track-artist text
   across that candidate set. Equal text pairs form one release/artist group.
   Without TPE2 or a single common track artist, strip case-insensitive trailing
   ` feat. X`, ` ft. X`, ` featuring X`, ` with X` suffixes and count stripped
   texts. A nonempty artist covering at least two-thirds of the set holds the
   release; otherwise use the job-local Various-Artists holder. Per-track credits
   stay in the manifest. There is no minimum distinct artist count: a two-artist
   split, duet or 11-plus-1 `feat.` album without TPE2 forms one release.
3. Only when **both release MBID and nonempty album-title text are absent** use
   separate release groups per entry. An artist MBID alone does not identify an album.

Disc is never a group key; it determines `medium_no` only after grouping. These
rules group local hints, not authenticated MBIDs. `match` and `write` consume the
checkpoint on retry, never regenerate its ordinals/groups from changed tags.
After `match` resolves each entry to an occurrence (mirror-verified or local) and
before checkpointing classifications, collapse entries resolving to the same
occurrence within this job in two ordered passes. First derive an **effective
disc** per release group: if no entry carries a disc tag, use disc 1 for all its
entries (ordinary single-disc rips). If any entry carries a disc tag, each entry
needs its own positive disc value; absent, malformed or nonpositive values remain
missing. An absent/invalid track number is always missing. Freeze effective discs
in the manifest before dedup; all references to claimed pairs below use this
normalization. It never supplies a missing **mirror** position or authorizes a
global match. A positive `(disc, track)` pair alone never collapses anything:
it remains an untrusted hint. First, within each release group, consider entries
with the same positive effective `(disc, track)`: collapse
them only when identity also agrees — for mirror-verified entries only when
`match` resolved both to the same occurrence key, for local entries only when
the claimed pair is equal AND (normalized titles agree AND durations agree
within 2 seconds or 1%, whichever is larger, OR fingerprints are equal when both
present, OR claimed recording MBIDs are equal and non-NULL). Any other same-pair
entries are contradictory pairs among distinct occurrences, not duplicates, and
fall through to the whole-group ordinal fallback below so no file is dropped.
The winner of a true duplicate set is the lowest `audio_ordinal` (format
preference is not a tie-break; ordinals are unique); checkpoint losers as
`duplicate_of` and surface the loser list in the job result shown to the user.
Only then decide the frozen local positions for the surviving distinct
occurrences: claimed-position duplicates collapsed above never trigger the
whole-group fallback by themselves, but any missing pair or any contradictory
same-pair among distinct survivors sends the whole release group to the
`(1, audio_ordinal)` fallback (see the local-track rule below). Second, group
the survivors by the resolved (release key, medium_no, track_no) — mirror
occurrence for verified matches, manifest-derived local key for local matches —
and keep exactly one winner per group, the lowest `audio_ordinal`. Record losers
in the checkpoint as `duplicate_of` the winner for diagnostics and list them in
the job result; they write no separate track, source, membership or media row.
The winner's `source_selector` is the `track_sources` source for that
occurrence. After `match` and before building any `write` statement, also
collapse artist groups by resolved artist key and release groups by resolved
release key (`mbid` for verified rows, `local_key` for local rows), merging
colliding groups under one winner so untrusted hint variants
(`The Beatles`/`Beatles, The`, `Abbey Road`/`Abbey Road (Remastered)`, or two
claimed MBIDs resolving to one mirror row) cannot emit two rows with one key.
No multi-row statement in `write` may
contain a repeated key for `artists (mbid)` and `releases (mbid)` on their
partial unique MBID indexes, for `artists (local_key)` and `releases (local_key)`
on their unique local-key indexes, or for `tracks (release_id, medium_no, track_no)`,
`track_sources (track_id)` or `library_tracks (library_id, track_id)`.
SQLSTATE 21000 (duplicate key within one statement) is a deterministic bug, never
retried: fix the dedup, do not add it to the retry set.
Before `Writing`, also checkpoint per-entry match classifications (including the
dedup winners/losers above) and the trusted
mirror metadata snapshot used; a write retry does not rematch against a changed
mirror. Retain the checkpoint through job retries/replay; the `write` transaction
copies the relevant source selection into the lifetime encrypted `track_sources`,
not merely a checkpoint URL or expiring KV reference.

For artists/releases, CHECK exactly one of `mbid` and `local_key` is non-NULL.
Mirror-verified writes upsert on the partial unique MBID indexes (`ON CONFLICT
(mbid) WHERE mbid IS NOT NULL`); local writes upsert on `local_key`. The stable
local key is a versioned length-prefixed tuple `(ingest_job_id, entity_kind,
manifest_group_first_audio_ordinal)`: use the lowest `audio_ordinal` in that entry's
artist group for an artist, or release group for a release. This makes multi-album
retries deterministic without conflating those two groupings. Every local
artist/release write also populates indexed `local_job_id` with that same job id
(plus a one-time backfill parsing existing keys); the erasure-time local
sweep queries `local_job_id` while the job still exists, and periodic
local-catalog GC enumerates by `local_key IS NOT NULL` on the unique index —
neither path parses `local_key` contents at runtime (presence test only), so
provenance nulling cannot hide a local row from GC. For local tracks,
first apply the identity-gated claimed-position collapse above, then use claimed
`(disc, track)` for the surviving distinct occurrences only when every survivor
in that release group has a positive, unique pair AND no same-pair group in that
release group held distinct identities; otherwise the whole group uses
`(1, audio_ordinal)` (a collapsed FLAC/MP3 duplicate set alone does not force
this — only a missing pair or a contradictory same-pair among distinct survivors
does). Freeze that choice in the manifest. These local positions **never authorize a global
match**. Separate unmatched jobs may remain distinct until explicitly matched.
A known but ambiguous or contradictory release claim stays only in the local
release's `release_mbid_hint`; the hint is non-unique, is not a canonical MB join
key, and is retained for later explicit reconciliation.

The ingest `write` transaction upserts artist, release, then tracks in ascending
`(medium_no, track_no)` order; every multi-row statement orders its input rows by
that same key. It uses their **returned local ids**, including on conflicts, for
membership and the curated source. Different ingest jobs matching the same verified
release position converge to one track; `(library_id, track_id)` makes repeated
membership a no-op. Tenant claims cannot overwrite shared metadata on conflict.
If a claimed recording MBID contradicts the mirror, or an existing shared row's
MBID contradicts the trusted occurrence, classify that entry as local: write it
under its manifest-derived local release/track key with NULL canonical MBIDs and
retain the release hint. Use trusted MB metadata when available, otherwise that
user's file tags only on the local rows. Complete the import's membership/source
writes for that local track; do not abort the import, overwrite the shared row, or
insert a second global occurrence. Record the conflict for separate reconciliation.
Retry the entire idempotent write transaction on SQLSTATE `40P01` or `40001`, with a
bounded maximum of three attempts and backoff; after exhaustion fail the job for
normal retry/dead-letter handling.

For a second admin ingest of the same shared track, `track_sources` remains
one slot per `track_id` (2026-11-03 revision: the curated source is
service-owned, not per-user). Ordering is persisted on the rows themselves,
independent of whether the ingesting job still exists: at write, the
curated source's `accepted_seq` and each media mapping's `accepted_seq`
copy the ingesting job's monotonic `accepted_seq` (plain NOT NULL values,
never nulled; `source_job_id` is provenance only and takes no part in
ordering or serving). `accepted_seq` is the sole ordering truth: the
database assigns it at the admission `INSERT` that writes the `queued`
`ingest_jobs` row, and that insert is the point of acceptance — a job has
no ordering position before it. `accepted_at` is a caller-bound timestamp
(BIGINT unix seconds): a caller clock can skew, tie at second
granularity, or disagree with admission order, so `accepted_at` is never
compared for replacement or serving, and where the two orders disagree
`accepted_seq` wins. A replayed admission allocates no new seq: the
deterministic job id hits `ON CONFLICT (id) DO NOTHING` and the existing
row's seq stands. Sequence gaps from rolled-back admissions are expected
and irrelevant; only greater-than comparison matters. (The one exception
is the forward migration, which numbers jobs that predate the column in
`(accepted_at, id)` order before the identity sequence takes over —
rule 3.) Under the source-row conflict lock, only a job whose
`accepted_seq` is greater than the stored `track_sources.accepted_seq` may
replace the encrypted source — so a later correction ingest replaces a
source whose original ingesting job was erased (provenance nulled, seq
retained), and a replayed older job never replaces it. In that same transaction, superseding the
source makes older `track_media` rows ineligible for serving and removes the
stale global media mapping; shared cache objects remain while any mapping or
`release_art` row references them. Associate each verified media mapping with
the `accepted_seq` of the job that produced it (a mapping published by an
ADR 0013 cache fill against the current source copies that source's
`accepted_seq`). Serve only mappings whose
`accepted_seq` equals the current `track_sources.accepted_seq`; the match
is on those NOT NULL copies, never on `source_job_id` equality — two rows
whose provenance is both NULL do not match each other, and media from a
superseded seq stays ineligible after its job is erased. When
several hashes exist for the current seq, choose latest `verified_at`, then ascending
`content_hash` as a deterministic tie-break. This preserves a usable source
and an unambiguous media choice after retries or re-ingests. Local-to-MB
consolidation is separate transactional work: preserve/remap membership,
playlists and the curated source before retiring a duplicate; don't mutate
keys on conflict or discard data. An MBID is never a local track id/source FK.

Catalog access is library-scoped by default. Every read or write that takes or
returns a catalog id — native `/v1/artists`, `/v1/releases`, `/v1/tracks`,
`/v1/search`, `/v1/playlists` (including embedded track rows), `/v1/plays`,
`/v1/library`, and Subsonic `getArtist`, `getAlbum`, `getSong`, `search3`,
`getPlaylist(s)`, `getCoverArt`, `stream`, `scrobble`, plus `getMusicDirectory`/
`getAlbumList2`/`getIndexes` and any directory/list/index call where it lists
catalog rows — resolves ids only through the caller's own libraries:
`libraries(user_id = caller) → library_tracks → tracks → releases → artists`.
A non-member artist/release/track id returns 404 (native) or Subsonic error 70;
`search3`/search returns only member rows. A new endpoint that takes or returns
a catalog id is denied until it declares how it applies this gate.
Public playlists (`playlists.is_public=TRUE`, retained from 0003) are the one
visibility exception, and they are metadata-only for non-owners: a non-owner
read of a public playlist returns only `public_id`, `name`, `is_public` and the
entry count — never embedded track rows, catalog ids, file tags, `coverart:`
ids, or the legacy `items` JSONB. The merged shapes are distinct and are
narrowed separately (verified against main `workers/api/src/library.rs`):
`playlist_read_statement` (`SELECT public_id, name, items, is_public ...
WHERE public_id=$1 AND (owner_user_id=$2 OR is_public=TRUE)`) is the one
that returns `items` to any caller, while `playlist_list_statement` already
selects only `public_id, name, is_public` under `WHERE (owner_user_id=$1 OR
is_public=TRUE)` with cursor paging — it takes no `public_id` and never
returned `items`. The read keeps the owner-or-public predicate for the
metadata row, but the `items` column and any backfilled `playlist_tracks`
rows are projected only when `owner_user_id=caller`; non-owner
projections return an empty items/entry set with the count. The list keeps
its metadata-only shape and gains only the entry count column. The
non-owner entry count has exactly one source per phase with no mixed
window: before the implementing-PR cutover it is
`jsonb_array_length(items)`; the freeze, the where-resolves backfill, and
the narrowed projection land atomically in that one PR, so after cutover it
is `COUNT(*) FROM playlist_tracks WHERE playlist_id=$pid` — never
a sum or max of the two. Unresolved legacy entries (opaque refs that never
resolve) stay owner-only and are excluded from the non-owner count by
design; the implementing PR's acceptance asserts post-backfill count equals
the pre-freeze `items` length for fully-resolvable playlists. The legacy `items` column is readable by the playlist owner
only during transition (opaque refs, never guessed into track rows), never by a
non-owner. An owner read resolves embedded rows through the owner's own
memberships exactly like any other playlist read. Local-row provenance is
derived via the indexed `local_job_id` → `ingest_jobs` (whose `user_id` is
the acting admin, never an end-user owner) while that job exists; after the
acting admin's erasure the provenance is NULL and derives nothing.
Visibility still comes only from
the library-scope rule, never from job provenance, present or nulled. `local_key` parsing is
legacy backfill only, never a runtime access path (the GC presence test
above does not parse it).
Mirror-verified global rows (when they ship) use the same membership gate: shared
metadata is readable only for tracks in the caller's library. Audio
additionally requires active entitlement and a curated source for the track
(ADR 0013); there is no grant. **Artwork is membership-plus-entitlement-authorized metadata:**
art is excluded from the ADR 0013 audio cap; refills require current
entitlement (rule 4 / ADR 0004) as well as membership. `release_art`
holds a durable source descriptor and a nullable cache pointer; ingest `write`
records the descriptor, then a separate idempotent **post-write `art` stage**
acquires and caches bytes (ADR 0013, retaining ADR 0003's art model). Local
releases use tag-embedded art selected from the track's curated
`track_sources` payload as recorded at admin ingest; verified global releases
use only Cover Art Archive via the trusted release MBID, never tenant artwork. The schema
has one row per `(release_id, rendition)`; launch supports only `original`, which
is therefore the primary. Other sizes/renditions are deferred, not extra rows or
unbounded transforms. `content_hash=NULL` means uncached, not unrecoverable;
ADR 0003 defines refill and FK-safe expiry.

The `coverArt` id in `getAlbum`, `getSong` and `search3` is the opaque
`coverart:{release_id}`, never the raw hash. `getCoverArt` checks release membership
and current entitlement **before** resolving the art descriptor, reading R2 or scheduling a refill. It
serves the original from `nntunev2-art-{staging,prod}`, or takes the art-specific
refetch path. A non-member, unknown id, unavailable artwork or raw-hash request
returns 404 (native) / Subsonic error 70; temporary upstream failures are retryable
errors, not a cross-user fallback. Play/scrobble writes resolve the played track
through the same memberships before accepting the event.

Membership writes are ownership-checked, so membership cannot be self-asserted.
A `library_tracks` row requires the track to exist in the shared catalogue
(with its curated `track_sources` row, created only by admin ingest `write`,
never by a library edit). There is no import-proof predicate: no caller
"owns" a source, and holding a track id confers nothing until membership is
written under ADR 0006's gate. Catalogue existence alone does not make a
track addable: a membership write by raw track id for a track outside the
caller's reachable set (not already reachable through the caller's own
memberships, an own dormant playlist entry, or an entitled catalogue
surface when one ships) is itself rejected 404 (native) / Subsonic error
70 — for local and mirror-verified tracks alike — so a write can never mint
the membership that would make an unreachable track readable, and the
rejection reveals nothing about whether the id exists. No entitled catalogue
discovery/add surface is specified or delivered by this alignment. A new
subscriber with neither an existing membership nor an own dormant entry has
no initial-membership path here: library browse/playback is unavailable for
that subscriber until a separately specified, authorized catalogue surface
ships. Admin ingest creates catalogue content, not implicit subscriber
membership. Existing memberships and own-entry restore remain usable under
their gates; no raw-id add, entitlement-only bypass or new product surface is
introduced to hide this dependency (ADR 0006, Consequences).
A `playlist_tracks` row requires both: the
caller owns the playlist (`playlists.owner_user_id` = caller, resolved via
`public_id`) AND the track is in at least one of the caller's libraries
(library membership, the same predicate reads use). The BYOP-era third
predicate (caller-held own source) is retired with per-user sources. Library
edits move or copy only tracks between the caller's own libraries; they
cannot mint sources or cross-user ownership. `playlist_tracks.track_id` is
therefore a doubly-checked FK, not an unrestricted FK.

Playlist entries have their own ids so the same track may occur repeatedly.
The deferrable `(playlist_id, position)` constraint allows transactional position
shifts/reorders. Removal semantics: deleting a library, a playlist, or an
account runs the explicit batched procedure in rule 3 (enumerate affected
`(user_id, track_id)` pairs and release ids, fixed serializer order, per-batch
membership delete and art invalidation; curated sources are not user data
and are never cleaned up by it) —
never a bare FK cascade that silently drops `library_tracks`/`playlist_tracks`
rows without running that cleanup. Track-row deletion is allowed only after explicit local-catalog GC or consolidation has checked all library/playlist references and remapped references where applicable; it never cascades silently. Removing a track from the caller's last library, or
deleting the last library holding it, does NOT delete that caller's playlist
entries for it: the rows (including their non-NULL `track_id`) are retained
with stable positions and counts, but become dormant — dormancy is determined
by the absence of that caller's `library_tracks` membership. Reads return only
the entry id and position with a `dormant: track not in any library` tombstone
instead of track metadata (the tombstone exposes no track id), and
`stream`/`scrobble` for a dormant entry return 404 (native) or Subsonic error
70. The track's curated `track_sources` row (rule 3 as revised: retained with
the catalogue, independent of this caller) permits restoring that same local
or verified track to an own library **only** through the entry-keyed restore
operation `POST /v1/playlists/{playlist_id}/entries/{entry_id}/restore`
with body `{library_id}` (declared in ADR 0006): it resolves playlist, entry
and destination-library ownership first, and requires the owned `entry_id`
to belong to the path `{playlist_id}` (mismatch returns 404 native / Subsonic
70, even if the caller owns both playlists). Only then does it resolve the
track through the entry and its curated source — never through a caller-supplied
catalog id — insert the library membership, and re-activate matching dormant entries in place without
reordering. A plain `POST /v1/library` with a non-member track id cannot perform
this restore and stays 404/70. Evicted media is not rebuilt by restore: the
next play serves through the backend pool and ADR 0013 refill handles the
cache. If the track itself was removed from the catalogue (source deleted
with it), neither the restore operation nor a library edit can restore
playable content: require a new admin ingest. Knowing a track id alone must
not create a membership. Dormancy does not bypass caps.

Implementation acceptance covers concurrent different-job admin ingests of
one matched release position (one global row, one library count), with the
job of greater persisted `accepted_seq` replacing the curated source and invalidating the stale
global media mapping; serving selects only a hash whose `accepted_seq`
matches the current source and
uses the documented deterministic tie-break. Include replacement after
erasure of the original ingesting admin: the surviving source (provenance
nulled, `accepted_seq` retained) is replaced by a later correction ingest
and not by a replayed older job; serving between the erasure and the
replacement selects only media whose `accepted_seq` matches the current
source, and stale-seq media with nulled provenance is never served on a
NULL-provenance match. Include a forward-migration case with pre-existing
`ingest_jobs` rows whose physical order differs from `(accepted_at, id)`:
the backfilled job seqs (and the copies on sources/media) follow
`(accepted_at, id)`, and the identity sequence continues above the
maximum backfilled value. Include forward-key collision cases: multiple
legacy users/jobs for one `(track_id, content_hash)`, stale versus current
seqs, missing fresh curated source, identical verification timestamps and
inconsistent candidate metadata. Only service-reverified current-source
candidates survive; the documented total tie-break selects one whole row
before PK creation, otherwise no mapping is promoted. Legacy source
ciphertext is never rebound, and object deletion still obeys shared references.
Include post-migration ordering-truth cases: a
later-admitted job with an earlier caller-bound `accepted_at` replaces by
seq, and an earlier-admitted job with a later `accepted_at` does not.
Include opposite-order multi-track
inputs to prove sorted upserts and bounded retries. Cover the same recording on
two releases and two positions on one release (distinct tracks), multidisc positions,
NULL mirror `track_no` remaining unknown/local, unmatched-job retry, deterministic
artist/release grouping across a multi-album manifest retry, and an ambiguous match
retaining its `release_mbid_hint` without guessing. Also require:

- Interleaved PAR2/NFO/audio and archive members produce audio-only ordinals;
  one artist across two release groups preserves those relationships on checkpoint
  replay. Missing pairs or contradictory pairs among distinct occurrences trigger
  the frozen whole-group ordinal fallback, while valid multidisc pairs are
  preserved locally; claimed-position duplicates are collapsed first and never
  trigger the whole-group fallback by themselves.
- Without the producer or mirror occurrence projection, no normalized write mints
  a global release/track, even with plausible manifest MBIDs and positions.
- Tenant A claims a popular release position with a wrong recording/title/duration;
  A's conflicting claim stays local and cannot seed shared metadata. Tenant B's
  correct import still completes with mirror-supplied metadata. An already-existing
  contradictory shared MBID also yields a local fallback with membership/source
  intact, not an import failure or shared overwrite.
- Library-scoped reads and ownership-checked writes: local rows are catalogue
  rows owned by the ingest job/catalogue, not by any user (2026-11-03
  revision), so there is no "A's local track" — only a local track that is in
  A's library and outside B's reachable set. User B requests that local
  artist, release and track's ids on every catalog endpoint (including
  playlist reads, cover art, plays/scrobble, and directory/list/index calls) and
  gets 404 (native) or Subsonic error 70, and `search3`/search never returns
  them; only rows reachable through the caller's own `library_tracks`
  memberships are readable. B then attempts to add that local track id to B's
  library and to a B playlist by raw id: the membership writes themselves are
  rejected 404 / error 70 (a track outside the caller's reachable set is not
  addable by id — holding an id confers nothing, and the write must not mint
  the membership that would make it readable), and every read endpoint —
  including the playlist, cover art for the release, and a scrobble for the
  track — still returns 404 / error 70. The same write rejection applies to a
  mirror-verified catalogue track outside the caller's reachable set at
  launch; catalogue tracks become addable only through a caller-reachable
  surface (own membership, entry-keyed restore, or an entitled catalogue
  surface when one ships), never by raw id.
- Same-job duplicates: two files in one NZB (for example FLAC and MP3 copies
  claiming one `(disc, track)` with agreeing titles/durations) resolving to one
  occurrence complete with one track and one source (winner is the lowest
  `audio_ordinal`; loser checkpointed as `duplicate_of` and listed in the job
  result); no statement carries a repeated key and no 21000 occurs. A local
  12-track album plus 12 duplicate-format copies with identical tags yields 12
  tracks with the claimed disc and track numbers preserved. With track tags 1–12
  and **no disc tag on any file**, 12 FLAC + 12 MP3 copies still yield 12 tracks
  at effective disc 1 / claimed tracks 1–12, not 24 ordinal tracks.
- Distinct identities sharing a claimed position are never dropped: 12 singles
  sharing one album title with distinct artists and every file tagged track 1/1
  import as 12 tracks (identity disagreement forces the whole-group
  `(1, audio_ordinal)` fallback); two entries claiming one position but resolved
  by the mirror to different occurrences both write. In a **mixed tagged/untagged
  disc group**, an absent disc remains missing and triggers the local whole-group
  fallback. A malformed/zero disc does not qualify as the all-tags-absent case;
  missing/invalid track tags still trigger fallback. Mirror NULL positions remain
  unknown regardless of the local effective-disc rule.
- Resolved-key artist/release collapse: two text groups in one job
  (`The Beatles`/`Beatles, The` artists, `Abbey Road`/`Abbey Road (Remastered)`
  releases) resolving to the same verified mirror artist and release complete
  with one artist row and one release row; no statement carries a repeated
  `mbid` or `local_key` and no 21000 occurs.
- Text grouping and candidate sets: text-only album (12 tracks with album/artist
  text but no MBIDs) forms one local artist and one local release. An 11-track
  album plus one `feat.` track without TPE2 (two distinct track-artist texts,
  dominant stripped artist >= 2/3) forms one release under the dominant artist,
  not 12 releases. A two-artist split without TPE2 and no dominant artist forms
  one release under the Various-Artists holder. A two-album NZB without TPE2
  (album X by A, album Y by B) forms two releases. A compilation sharing one
  release MBID hangs under the Various-Artists holder with per-track credits
  deferred to manifest tags. Disc is never a group key: a two-disc text-only
  album (disc 1/disc 2 tags, one title) yields one release with `medium_no` 1
  and 2. Twenty-four files with one release MBID and titles `X [CD1]` / `X [CD2]`
  form **one** release with media 1 and 2, even before the mirror projection ships;
  a shared release MBID with no album titles also forms one local release. Distinct
  MBIDs with equal titles stay separate, and no-MBID title-only groups still work.
- Playlist/library consistency: for both a local and a mirror-verified track T,
  remove T from its last library while P references it. Assert stable P entry ids,
  positions and counts, unchanged non-NULL `playlist_tracks.track_id`, tombstones/no
  metadata and stream/scrobble 404/70; the curated source is retained with the
  catalogue regardless of any user's references (2026-11-03 revision). Restore via the public
  entry-keyed operation `POST /v1/playlists/{playlist_id}/entries/{entry_id}/restore`
  with an own `{library_id}` and assert entries re-activate in place and
  playback then serves via the shared cache or backend pool; a plain `POST /v1/library` with the
  dormant track id stays 404/70 and does not restore. Negative cases: restoring
  with another user's entry id, an own entry from a different path playlist
  (even when the caller owns both), or a dormant entry whose track left the
  catalogue returns 404/70 without a membership write. A new subscriber with
  neither membership nor an own dormant entry cannot add by raw id; no
  first-membership availability is claimed before an entitled catalogue
  surface is separately specified and shipped. Deleting the last playlist entry (or playlist)
  with no library membership deletes only user rows — never the curated
  source, the global mapping or cache objects. Run a plain `DELETE` of a playlist holding a
  dormant track with no library membership and a plain `DELETE` of a library
  holding T with no playlist reference, and assert only the user rows are removed
  (including after a crash between batches) while T, its curated source and
  the global mapping survive in the catalogue. After such an ordinary
  user-row deletion, re-add/restore of the deleted entries is rejected 404/70
  not because the source disappeared — it did not — but because the entries
  and memberships themselves are gone and there is no add-by-raw-id path:
  membership is minted only through a caller-reachable surface (entry-keyed
  restore of a still-owned dormant entry, or an entitled catalogue surface
  when one ships). Separately, catalogue removal (the catalogue-lifecycle
  deletion of the track and its curated source, the only way a curated
  source disappears) makes restore/re-add 404/70 because the track no longer
  exists, per the negative cases above. Any membership removal retains the curated source. Race
  re-add against catalogue track removal: no committed membership may lack its
  track. A playlist
  write for a track in no caller library is rejected. Schema FKs on
  `library_tracks`/`playlist_tracks` are `RESTRICT`/non-cascading so a bare
  cascade cannot bypass the procedure. Deleting a library removes only that
  user's membership rows; global media mappings and curated sources survive.
  Account deletion erases the user's outbox/events/ledger before tracks/users
  (including the `play_events` and outbox track/user FKs), then processes
  memberships, local catalog, jobs and remaining user-FK children
  in valid FK order; no *collectible* local tracks/releases/art or tenant
  tags survive. Unreferenced but source-pinned catalogue rows must survive —
  satisfying this assertion by deleting shared catalogue content is a failure.
  Include an account with played collectible local tracks and pending outbox
  rows and assert no 23503 on track/user deletion. Include an ingesting admin
  whose jobs produced catalogue tracks still in other users' libraries and
  assert erasure completes with no 23503: curated sources, global mappings
  and local catalogue rows survive with `source_job_id`/`local_job_id`
  provenance nulled; the admin's user/job rows are removed, but the no-expiry
  `ingest_originals` bytes, content hash, immutable job identity and envelope
  remain decryptable under unchanged AAD after the required FK detachment.
  Assert the applied originals RESTRICT FK blocks job deletion before that
  forward conversion; no migration/runtime success is claimed by this ADR.
  Then remove the last library membership and playlist reference to one of
  those surviving local tracks: periodic GC enumerates by `local_key`
  presence, not nulled `local_job_id`, but retains the source-pinned track,
  source and mapping. Only a separate explicit catalogue-retirement decision
  permits their FK-ordered deletion (media/source/other track children and
  events before track, then empty release/art/artist rows). A source-less,
  unreferenced local row is collected by periodic GC with per-track event
  erasure and no 23503. Both paths leave no uncollectable catalogue orphan.
  Billing gate: delete a paying and a past_due account and
  assert remote cancellation is confirmed terminal before local billing rows are
  removed; include an account whose `billing_operations` row is still
  `submitted`/`needs_reconcile` at deletion time and assert the gate resolves
  it, lists all remote subscriptions, and cancels each immediately under the
  pinned contract before deleting rows. A `deleted_billing_tombstones` row
  retains customer id (when non-NULL), email HMAC and open
  invoice/debt refs (no row when no customer and no history); the Stripe
  customer is retained; a webhook for that tombstoned customer with a still-live
  remote subscription cancels it and alerts, otherwise it reconciles without
  recreating a user; and re-registering the same email HMAC still matches
  the tombstone for debt reconciliation per ADR 0005. Deleting an account that
  never reached Stripe writes no tombstone and does not wedge. Include a user who
  previously removed the final local library membership and playlist reference:
  periodic local-catalog GC must find/delete those rows by enumerating
  `local_key IS NOT NULL` on the unique index — not via memberships, never by
  parsing `local_key` contents, and not via `local_job_id` (only the
  erasure-time sweep may use that path, while the job rows exist). GC played-track case: play a
  local track, remove its final membership and playlist reference, then run the
  periodic local-catalog GC and assert its outbox/event rows and track delete with no 23503
  while the user still exists; retire a duplicate local track and assert its
  outbox/events remap to the survivor. Race each writer (ingest write,
  library/playlist edit and restore, play-event writes, art
  descriptor/pointer publication) against setting the
  deleting marker; the marker waits for in-flight writers and no writer commits
  after it, and each fenced writer in this race returns 409 with
  `account_deleting` or `container_deleting` plus the blocking operation id
  (unauthenticated auth paths instead return the generic unknown-account
  response per rule 3). Assert schema marker
  columns and durable `delete_operations` cursor exist, cursor+batch commit
  atomically, crash resumes via the `delete` Workflow or hourly `delete-sweep`,
  re-enumeration includes memberships and entries until empty before
  container/job removal, `DELETE /v1/account|/libraries/{id}|/playlists/{id}`
  return 202 with an operation id readable via `GET /v1/operations/{id}`, and
  account completion removes all of the user's operation rows including
  in-flight scoped ones; a repeat DELETE returns the existing operation id with
  `202`; `GET /v1/operations/{id}` is owner-scoped and reports
  scheduled/pending/running/failed from the stored columns, with `erase_after`
  in the body for account (`scheduled`) rows so the client can show when
  erasure starts and whether cancel is still possible; a fresh account deletion
  polls as `scheduled` with the 24-hour deadline. Library/playlist `done` rows
  persist 7 days; the account result arrives by confirmation email. Index case:
  assert `(user_id, played_at)` and `(track_id)` indexes exist on
  `play_event_outbox` and on partitioned `play_events`, plus `(track_id)`
  indexes on `library_tracks`, `playlist_tracks`, `track_sources` and
  `track_media`, `(source_job_id)` indexes on `track_sources`/`track_media`,
  the unique `(local_key)` indexes on `artists`/`releases` (the periodic-GC
  enumeration path) alongside their partial `(local_job_id)` indexes,
  `(content_hash)` indexes on `track_media` and partial
  `release_art`, a `(user_id)` index on `auth_challenges` (`audit_log`
  reuses the existing `idx_audit_user` — no duplicate), a partial
  `(action, at)` index on `audit_log` for the `account_deleted:%` retention
  sweep, and a `(pepper_version, email_hmac)` index on
  `deleted_billing_tombstones`.
  At a seeded size assert EXPLAIN uses the index (no Seq Scan, no
  per-partition Seq Scan) for the GC reference test, GC enumeration of local
  rows by `local_key` presence (including rows whose `local_job_id` is NULL),
  a 500-track delete batch,
  an ingest_jobs delete during account erasure, the sweep step-5 mark test,
  and the tombstone debt check under every retained pepper version; the delete
  cursor keys on those real paths, the erasure-time local sweep queries
  `local_job_id`, and periodic GC queries `local_key` presence.
  Tombstone keyring case: rows under v1 and rotated v2 both match, and retiring
  v1 is refused while a v1 row remains.
  FKs remain restrictive; the two rule-5 exceptions are the only play-event
  deletions. Delete-account auth case: without a verified unconsumed
  `step_up_proofs` row the request is `403 step_up_required`; a consumed proof
  replays as `403 step_up_consumed`; a proof for another purpose, session, or
  action, or past its 15-minute `expires_at`, never satisfies the atomic
  consume (consume key is always the proof id from begin). Step-up slot case:
  re-begin after expiry succeeds (prior live row retired in the same
  transaction), switching method from magic-link to passkey-uv succeeds, and
  a 6th begin inside one hour for the same (session, action) is rate-limited;
  five failed complete tries increment `attempts` to 5 (wrong guesses match the
  lock by proof id, then fail the credential compare and run the no-credential
  increment) and lock the proof so the 6th requires re-begin. Binding
  case: presenting an ordinary login magic link (`purpose='login'`) or a login
  WebAuthn challenge to `step-up/complete` matches zero rows (complete
  predicates `purpose='step-up'` plus the bound hash/id) and is rejected;
  claiming a step-up link (`purpose='step-up'`) through the ADR 0008 login
  path matches zero rows (login predicates `purpose='login'`), returns the
  generic auth failure, never verifies a proof, never creates a session, and
  leaves the step-up credential unconsumed. Complete consumes only its bound
  credential; DELETE/cancel-deletion consume only the verified proof id
  (`{proof_id}` in the JSON body) with no credential term. Predicate case:
  complete with `verified_at` already set is rejected (it sets it); consume of
  an unverified proof is rejected.
  With it the request returns `202`, sends the confirmation email,
  creates a `scheduled` row with `erase_after=request+24h`, a sweep at +1h
  does not start erasure, cancel at the boundary versus executor start yields
  exactly one winner (loser 409/too-late), a new-device sign-in during grace
  plus fresh step-up cancels successfully, an authenticated login attempt once
  the operation is `running` fails `409 account_deleting` while an
  unauthenticated magic-link issue for the erasing address returns the same
  generic "check your email" 200 as a non-existent address (indistinguishable
  status, body, and timing class; no link sent), both leave no real-user
  `audit_log`/`auth_challenges` row, and completion leaves no
  `auth_challenges` row and only the retained sentinel
  (`user_id='deleted'`, `action='account_deleted:<operation_id>'`) audit row
  for that user, run against the real migration schema so the `NOT NULL`
  columns never see NULL (ADR 0006). Billing-gate case: the pinned
  delete-cancel request is sent to stripe-mock with OpenAPI validation and
  accepted (no `cancellation_details[reason]`).
- Cover art: B requests A's local art by `coverart:{release_id}` or raw hash and
  receives 404/70 **before any fetch**. A's member request refills embedded art from
  the curated source recorded at ingest; a verified-release member refills CAA
  art without any provider fetch. Neither path touches the audio cache gauge.
  Expire the art pointer after 30 idle days, then sweep: no FK failure, descriptor
  retained, authorized refetch works. A missing R2 object uses the same refill.
  Test post-write retry, crashes before/after pointer publication, two authorized
  concurrent refills, GC racing publication, source replacement during embedded
  fetch, and membership removal before publication/serve. No stale source, missing
  byte object or another user's local art may be served; unavailable art is 404/70.
  Assert the post-write stage acts as the job owner, not a system principal;
  repeated negative hits do no upstream work before `retry_after`, and a source
  change clears that wait including `transient_failures`. Three consecutive
  30-second transient timeouts escalate to `unavailable` with the one-hour
  negative cache (counter `transient_failures` 1→2→3 under the release
  serializer); a success or a selected-source change in between resets it to 0.
  Fully removing a non-selected member track with no playlist reference leaves
  the art pointer intact, while removing the selected art-source track clears
  it. A 12-track album embedding the same 3 MiB cover in every file stages one
  R2 object by hash and checkpoints only the hash tuple per entry — the
  checkpoint stays kilobytes, never tens of megabytes. Final-reference cleanup
  invalidates local art in the same transaction only when the selection
  changed, and an expired refill lease cannot publish.
- Delete-ops container typing: `DELETE /v1/playlists/{public_id}` creates a
  `delete_operations` row with `scope='playlist'` and `container_id` set to
  that `public_id` TEXT (library scope stores `libraries.id` UUID as TEXT;
  account scope stores NULL) — inserting the 22-char base64url handle and the
  `SELECT id FROM playlists` BIGINT into a UUID column is the 22P02/type
  failure this replaces. A repeat DELETE while the row exists returns the same
  operation id with 202, never a unique violation. `playlist_tracks.id` is the
  opaque UUID `{entry_id}` in URLs, tombstones and cursors (never a sequential
  internal key).
- Public-playlist metadata rule: a non-owner read of a public playlist that
  contains an owner-local track returns only name/entry-count metadata — no
  embedded track rows, catalog ids, file tags, `coverart:` ids, or legacy
  `items`. The legacy `items` column is never returned to a non-owner, even
  for unresolvable refs. Owner reads resolve embedded rows through the owner's
  own memberships.
- Step-up method split: an unsigned or wrong-key passkey assertion, a
  valid-signature assertion without the UV flag, and a valid UV assertion
  whose presented counter goes backwards (stored>0 with presented=0, or
  presented<stored) all leave `verified_at` NULL and increment `attempts`
  (no-credential-term UPDATE); only a challenge-matching, origin/rp-bound,
  signature-verified, UV-set assertion whose counter passes the pinned
  compare-and-set sets `verified_at` — presented>stored advances it, and the
  synced-credential stored=0/presented=0 case verifies without advancing. A
  bare challenge-id match never verifies.
- Merged playlist SQL rework: the implementing PR replaces
  `playlist_delete_statement` with the fenced rule-3 delete, freezes `items`
  writes, narrows the read projection for non-owners and adds the entry
  count to the already-metadata-only list per §6, and maps or retires
  `/api/playlists` onto `/v1/playlists`; the merged
  `library_single_row_visibility.rs` / `library_tests.rs` pins are updated in
  the same PR.

### 7. Existing migrations stay at their applied paths

Main has `migrations/0001_mb_mirror.sql` (mirror),
`migrations/0002_auth_vault.sql` (app), and `migrations/0003_library.sql` (app:
`genres` plus `playlists` with `id BIGSERIAL PK, public_id UNIQUE, owner_user_id
FK → users, name, items JSONB, is_public, created_at BIGINT`), all **top-level**,
and no migration runner.
This ADR keeps those paths and withdraws the draft's `migrations/{app,mb}/` move.
New migrations are forward-only, uniquely numbered top-level files with an
explicit app/mirror target in the reviewed runner manifest. Never glob every SQL
file into both databases. The future runner must keep per-database applied-file
checksums and reject drift; a directory name or file prefix alone is not routing.

No applied migration is rewritten or moved. `CREATE TABLE IF NOT EXISTS` does
not alter types, constraints or columns in existing tables — in particular, no
future migration may `CREATE TABLE playlists`: it would collide with (or no-op
on) the applied 0003 shape above. The target playlist model is implemented only
as a forward `ALTER TABLE playlists ADD COLUMN deleting_at` plus a new
`playlist_tracks` table FK'd to the retained internal `playlists(id)` (APIs
continue to take `public_id`; `owner_user_id` remains the owner). New app tables use
TEXT user FKs from the outset; no auth type conversion is required. Deploying
a migration runner/manifest and staging upgrade tests is separate implementation
work. Production DB creation/migration remains gated by the ops contract.

## Concrete implementation alignment (not already deployed)

- **Auth/vault (#15 merged):** retain every auth table/counter above.
  Superseded 2026-11-03 for credentials: do **not** build the additive
  per-user `providers`/`indexers` tables or migrate `provider_vaults`
  ciphertext anywhere. The follow-up is a forward credential-purge migration
  (drop `provider_vaults` and user-scoped provider rows; stored user
  credentials are destroyed, not re-encrypted into the pool) plus the
  `pool_providers` registry with row/field-bound envelopes for service
  accounts (ADR 0014, ADR 0008 as revised), gated by independent security
  acceptance. The legacy single-vault path in current code is removal-pending
  legacy, not a path new work may extend.
- **Ingest (#10 merged):** `workers/ingest/src/library.rs` currently upserts
  singular `library(idempotency_key, user_id, release_mbid, recording_mbids[])`;
  no table migration exists on inspected main. The implementation follow-up
  must inspect staging rather than assume this table exists, add normalized
  tables, and change the post-match writer. For any existing legacy rows,
  preserve idempotency/history and backfill local track ids only with an
  explicit per-file match; ambiguous recording arrays retain NULL MBIDs/source
  manifests rather than guessing associations. Keep legacy data/read support
  until parity is verified; never use create-if-absent as a conversion.
- **Playlists/genres (0003 applied on main via #28):** `migrations/0003_library.sql`
  `playlists` (`id BIGSERIAL PK, public_id UNIQUE, owner_user_id, items JSONB,
  is_public`) and `genres` are retained with all rows; the implementing PR adds
  only `ALTER TABLE playlists ADD COLUMN deleting_at` plus the new
  `playlist_tracks` table, backfills `items` JSONB entries to `playlist_tracks`
  where the opaque ref resolves (unresolvable entries stay readable by the
  owner through the legacy column during transition, never to a non-owner and
  never guessed into track rows), keeps `public_id` as the external handle,
  and treats `genres` as out of scope (no change here). Reads keep the merged
  owner-or-public metadata predicate but project `items`/entries owner-only
  per §6; mutations keep `owner_user_id` as the owner predicate. The
  rule-3 delete executor and §6 predicates operate on the retained internal id
  via `public_id` lookup; nothing in this docs-only PR creates, alters, or
  migrates those tables. The implementing PR must also rework the merged
  statements in `workers/api/src/library.rs`, which this ADR otherwise leaves
  untouched: replace the bare `playlist_delete_statement`
  (`DELETE FROM playlists WHERE public_id=$1 AND owner_user_id=$2` — fails
  23503 once a `playlist_tracks.playlist_id ... ON DELETE RESTRICT` row exists
  and bypasses `delete_operations`, the `deleting_at` fence and rule-3
  source/art cleanup) with the fenced rule-3 procedure (FOR SHARE on the users
  row and the playlist row resolved via `public_id`, reject non-NULL
  `deleting_at`, delete only through `delete_operations` + the batched
  executor); freeze writes to `items` (`playlist_insert_statement` /
  `playlist_update_statement` must stop writing `items` — 422 on items input
  or route it into `playlist_tracks` — because the column is read-only in
  transition and merged handlers would otherwise mint playlists that never
  reach `playlist_tracks`); narrow `playlist_read_statement` to the §6
  metadata-only projection for non-owners (drop `items` for non-owners) and
  extend the already-metadata-only `playlist_list_statement` with only the
  §6 entry-count column (`COUNT(*) FROM playlist_tracks`, cut over
  atomically with the backfill per §6 — the list was never an `items`
  carrier, so there is no "narrow the list" step);
  and map or retire the merged `/api/playlists` routes onto the declared
  `/v1/playlists` surface (ADR 0006 declares only `/v1`; no parallel
  `/api/playlists` contract survives). The same PR updates the merged
  `library_single_row_visibility.rs` / `library_tests.rs` pins (public-items
  visibility, mutation-lookup shape, delete path) in lockstep — the narrowed
  projection and fenced delete are breaking changes against those tests, not
  silent drift.
- **Playlist migration slice boundary (implementation plan):** the cutover is one
  indivisible implementation PR, not separate schema, backfill, read, or write
  deployments. It must carry the forward migration (`deleting_at` plus
  `playlist_tracks` only), the opaque-reference resolution/backfill, legacy
  `items` write freeze, owner-only legacy reads, `/v1` read/write/delete paths,
  entry-count projection, deletion fencing/executor integration, and the
  corresponding acceptance-test changes. The current `items` column remains the
  temporary source of owner reads and non-owner public-playlist counts until that
  PR's commit boundary; in the same atomic cutover, only non-owner public-playlist
  counts and resolvable owner entries switch to `playlist_tracks`. Unresolved
  legacy refs remain owner-readable from `items` until the later drop migration.
  There is no dual-write, mixed count, partial backfill, or
  deployable intermediate schema. Preserve `playlists.id BIGSERIAL` as the
  internal FK target and `public_id TEXT` as the only external handle; never
  recreate `playlists`, rewrite `0003_library.sql`, guess unresolved refs, or
  expose legacy `items`/track metadata to non-owners.

  **One-day limit:** the complete cutover cannot currently be credibly bounded to
  one implementation day. It changes existing write statements and API routing,
  read projections, the restrictive-FK delete path, the owner/container fences,
  and a data-dependent backfill in one coordinated cutover boundary; it must also update
  the existing exact-SQL and visibility pins and prove migration upgrade behavior
  against the applied 0003 shape. Splitting any of those into a deployed PR would
  break the atomicity contract above. Therefore this plan schedules no partial
  cutover implementation PR. First land only these bounded, at-most-one-day
  preparations; estimate the single cutover only after their prerequisites
  pass. If the atomic
  cutover still exceeds one day, keep it unscheduled and identify additional
  non-behavioral preparation rather than splitting its PR or weakening atomicity.

  The repository has `migrations/manifest.toml`, `migrations-gate`, and
  `api-migrations`, but these are not a per-database applied-history runner:
  `migrations-gate` checks repository ordering, targets, checksums and drift
  against the base branch, while `api-migrations` applies SQL to an empty
  throwaway database and checks replay safety. Neither records files applied to
  a real database. The current migration test also does not seed and upgrade a
  populated applied-0003 playlist shape. Therefore the runner is an explicit
  prerequisite, and these bounded preparations are safe before the atomic
  cutover. Slice 1 is a prerequisite for slice 2; slice 3 is independent:

  1. **Per-database migration runner (≤1 day; prerequisite, no playlist cutover).**
     Implement and test the smallest runner that reads each migration's explicit
     target from `migrations/manifest.toml`, applies app-targeted files only to
     the app DB and mirror-targeted files only to the mirror DB, and records the
     applied filename and SHA-256 checksum per database. Refuse checksum drift
     before applying further files; fail closed for missing/ambiguous targets,
     and make replay of an already-applied matching file a no-op. Add an explicit,
     opt-in adoption path for an existing database with no runner history: build
     canonical schema snapshots by applying each target's manifest migrations in
     order to throwaway databases running the same Postgres major version as the
     target, then compare the existing database's
     migration-owned catalog state (columns, types, nullability, defaults,
     constraints, indexes, sequences, foreign keys, function definitions, and
     trigger definitions and enabled states) against those exact post-migration
     snapshots. CI's `api-migrations` throwaway database is currently pinned to
     Postgres 17 while `docs/ops.md` records the app clusters at Postgres 18.6,
     so slice 1 must re-pin that service, or add a target-major job, before its
     snapshots are trusted; the target major is read from the target server
     itself, not hardcoded. Record the server major version (from
     `server_version_num`) in every snapshot, and refuse adoption — as a distinct
     version-mismatch refusal, leaving history untouched — when the snapshot
     major differs from the target database's major, rather than matching loosely
     or failing as unexplained drift. The comparison uses normalized, version-
     and OID-independent catalog facts only: it excludes internal foreign-key
     triggers and server-generated constraint names, and reads nullability from
     the column attribute rather than version-specific constraint rows (Postgres
     18 also stores NOT NULL specifications as `pg_constraint` rows; 17 does
     not). Adopt
     only one exact match for a contiguous target-specific manifest prefix;
     atomically record the matched manifest filenames and their trusted SHA-256
     values without executing historical SQL. Do not infer history from a maximum
     migration number or allow hand-inserted history rows. Refuse ambiguous,
     partial, unknown or drifted state, and leave history untouched on refusal.
     Any database with migration-owned schema but no history must fail closed
     until this explicit adoption succeeds. Execution-level acceptance: on
     throwaway DBs, verify a pre-populated app schema at 0008 with no history
     adopts and then replays as a no-op; a schema partway through a migration,
     including 0008 with its `auth_challenges_purpose_check` constraint present
     but its `auth_challenges_purpose_immutable()` function or trigger absent,
     or with the expected trigger definition present but disabled, or otherwise
     not matching a completed contiguous manifest prefix, unknown
     schema, and post-adoption schema drift all refuse without applying SQL or
     recording guessed history; also verify a snapshot built on a different
     Postgres major than the throwaway target refuses as a version mismatch
     without recording history. Also assert app-targeted
     routing, matching replay and altered-file checksum drift refusal. Existing
     `migrations-gate` and `workers/api/tests/run_migration_tests.sh` remain
     required source/empty-DB gates, not substitutes for these runner tests.
     Safeguards: throwaway DBs and synthetic migration inputs only; no staging or
     production connections, no edits/moves of applied migrations, and no playlist
     schema or behavior change. If the runner plus safe adoption path cannot
     credibly fit in one day, leave it unscheduled and add only non-behavioral
     preparation; the atomic cutover remains blocked on it.

  2. **Applied-shape rehearsal fixture and harness (≤1 day; no playlist cutover).**
     Build a synthetic app database, on the target Postgres major required by
     slice 1, that emulates a pre-runner deployment by
     applying app-targeted 0002 and 0003 without runner history, seed
     representative playlist rows after 0003, and exercise slice 1's explicit
     adoption path. Assert adoption matches and records the validated 0002/0003
     prefix without re-running either migration; then use the runner to apply the
     already-existing later app migrations. Assert playlist columns, internal
     BIGSERIAL ids, external `public_id`s, owner, order, `items`, and visibility
     flags remain unchanged. In a separate throwaway mirror
     database, execute the migrations selected by `target = "mirror"` in
     `migrations/manifest.toml`; assert the selected migration IDs exactly equal
     the mirror-target manifest entries and that no app-targeted migration ran
     there. This is an execution-level mirror-routing check, not an inference
     from the unfiltered `api-migrations` runner or `migrations-gate`. Reuse
     `migrations-gate` for repository ordering, targets, checksums and drift, and
     run `api-migrations` for the empty-database app path; neither gate substitutes
     for the runner's separate mirror-database check. No playlist migration is
     introduced. Safeguards: synthetic data and throwaway DBs only; no production
     or staging DB access, no edit/move of applied migrations, and explicit
     app/mirror manifest targets. This proves the starting point without
     releasing a new playlist schema or read path.

  3. **Legacy-data fixture package (≤1 day; fixtures only, no runtime/schema or
     acceptance-test edits by the implementation author).** Have the Test Author
     prepare deterministic, non-production fixture inputs representing: an
     owner playlist with all opaque refs resolvable; a mixed resolved/unresolved
     `items` array; an all-unresolved array; empty items; a public playlist with
     owner-local tracks; repeated refs/order; and distinct internal BIGSERIAL ids
     versus 22-character `public_id`s. The fixture must encode expected owner
     reads, non-owner metadata/count only, resolvable entry order, and unresolved
     owner-only legacy remainder without asserting guessed tracks. Acceptance
     checks are fixture-schema validation plus the existing
     `library_single_row_visibility.rs` and `library_tests.rs` baseline unchanged.
     Safeguards: synthetic identifiers/data only; no staging or production dump,
     SQL execution, data mutation, schema change, behavior change, or edits to
     Test Author-owned acceptance tests by the implementation author. This slice
     only supplies inputs for the later atomic PR; it does not release reads.

  4. **Single atomic playlist cutover PR (≤1 day, hard ceiling; not yet estimated
     as fitting).** This slice is explicitly blocked until slice 1's per-database
     runner and adoption path, slices 2–3's rehearsals/fixtures pass, and the
     normalized catalog schema and post-match ingest writer described above have
     landed and passed only the non-playlist §6 checks for normalized
     ingest/match/write, ownership-checked library membership and `track_sources`,
     deterministic local/mirror identity and grouping, and library-only catalog
     reads/writes. No new playlist schema or behavior may be required to satisfy
     this prerequisite: §6 checks whose preconditions or
     assertions need the cutover's new `playlist_tracks` table, `/v1/playlists`
     routes, playlist delete, or entry-keyed restore/dormancy belong to this slice
     and are required cutover acceptance below. Slice 2's rehearsal may seed and
     verify the retained 0003 `playlists` shape, but does not require the cutover
     schema or routes. The current migration history does not create `tracks`,
     `library_tracks`, or `track_sources`, although `playlist_tracks.track_id`
     references `tracks(id)` and playlist ownership checks require the caller's
     library membership and source rows. Treat this as separate prerequisite work,
     not work to absorb into or split from the atomic playlist cutover; do not
     estimate or schedule the cutover until the prerequisite exists. On each
     existing populated database without runner
     history, adoption is a one-time bootstrap before the first runner-managed
     migration; empty databases use the runner's empty-database path. Under the
     existing ops contract, verify the intended staging app database has the
     expected adopted/applied history and no drift before cutover; adoption
     there uses only snapshots whose recorded Postgres major equals the staging
     server's major, per slice 1's version-mismatch refusal. If it is still
     unadopted, complete adoption before any normalized-catalog or playlist
     migration; never rerun adoption after runner-managed history exists. The
     runner must refuse to proceed if adoption does not match one exact known
     schema prefix. This is not authorization to connect to or migrate production.
     The implementation
     owner must either demonstrate a one-day estimate for the complete scope above
     or leave this implementation unscheduled and add only further safe
     preparations.
     Required acceptance fixtures/checks in that PR: the complete fixture package
     from slice 3; owner/public/private/unknown and unauthenticated read/list cases;
     visible public metadata with no non-owner `items`, entries, catalog ids, tags,
     or cover-art ids; owner-only unresolved legacy reads; count equivalence for
     fully resolvable lists at the freeze boundary; migration/backfill idempotence
     and before/after row-count/order reconciliation; duplicate and unresolved ref
     handling; write rejection or canonical route for legacy `items`; the joint
     §6 `Playlist/library consistency` acceptance cases for local and
     mirror-verified tracks, including cross-user playlist reads and rejected
     cross-user playlist inserts, stable entry ids/positions/counts and
     metadata-free dormant tombstones when the last library membership is removed,
     entry-keyed restore to an own library, negative cross-user/missing-source/
     ordinary-library-add cases, and curated-source retention independent of
     library/playlist references (user-row deletion never removes it); the
     `playlist_tracks(track_id)` index exists and is used by the seeded
     GC/reference test and RESTRICT/delete cleanup;
     concurrent writer-versus-delete fence; DELETE returning 202 and resuming
     through the durable executor; plus the existing exact SQL pins and visibility
     tests in `workers/api/tests/library_single_row_visibility.rs` and
     `workers/api/tests/library_tests.rs` updated in lockstep. Forward-only
     safeguards: allocate the next unique top-level migration number after the
     current highest entry in `migrations/manifest.toml`, target the app DB
     explicitly through the per-database runner, and require its
     applied-file SHA-256/drift refusal and replay gates, retain all 0003 playlist
     rows and existing columns until the same PR's coordinated migration/backfill/
     read-write cutover passes parity checks; add only the specified nullable
     marker and new entry table, preserve restrictive FKs, and drop legacy `items`
     only in a later separately reviewed forward migration after verified
     parity/retention criteria. Never edit an applied migration,
     `CREATE TABLE playlists`, dual-write, count from both stores, reverse/rollback
     by destructive DDL, or test against production.

- **Ingest manifest producer (new alignment work):** the current parser's flat
  `ParsedNzb.message_ids` and `LibraryWrite.recording_mbids` arrays do not contain
  the per-file selection, grouping or occurrence data above. Preserve NZB file
  boundaries and ordered segments through parse/repair; implement the
  tag/fingerprint producer at the start of `match` / `Matching` before occurrence
  lookup, persist `accepted_audio_manifest_v1` in `JobCheckpoint`, and extend
  `JobCheckpoint` and `LibraryWrite` to carry per-entry selections and match
  classifications into `write` / `Writing`. Do not infer
  file associations by zipping the two legacy flat arrays. Until this producer
  ships, every catalog association remains local; existing legacy writes are not
  evidence that the target manifest or normalized writer already exists.
- **Artwork (new alignment work):** add the manifest's embedded-art selector,
  durable `release_art` descriptor/cache fields, the post-write `art` stage and
  authenticated refill, source-change invalidation, negative caching and the
  three-reference-set GC contract in ADR 0003. Existing `write` remains SQL-only;
  no current Worker is claimed to implement this lifecycle.
- **MusicBrainz mirror (merged):** the current `mb_recording` shape cannot provide
  the per-release medium/track occurrence required by this catalog key. Revise
  ADR 0007 and add a forward-only mirror migration for a tracklist relation keyed
  by `(release_mbid, medium_no, track_no)`, with `recording_mbid` as its reference;
  expose that relation and authoritative MB artist/release/track metadata through
  `workers/mb`. Until that projection ships, **all** normalized release/track writes
  stay local with `release_mbid_hint`, even if the manifest claims exact positions.
  Manifest positions are not a substitute for the mirror. These are implementation
  follow-ups, not changes to the merged mirror or pipeline in this docs-only PR.
- **Stream/Subsonic/billing:** implement the target writers, envelope/pepper
  constraints, entitlement checks (no cache grants — ADR 0013), pool budgets
  (ADR 0014) and lifecycle with their contract tests.
  These changes are not implied by merging this document. Existing in-flight
  work may continue, but cannot claim alignment until its implementation matches.
- **Migration/release:** explicit DB targets, staging upgrade from the existing
  auth schema, replay/constraint checks, and rollback/read compatibility precede
  release. No production migration, data removal or key rotation is done here.
