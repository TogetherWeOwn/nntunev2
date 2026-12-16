# NNTune v2 Threat Model (STRIDE)

Owner: CISO · Status: living document (finding IDs map to Paperclip child cards; card identifiers are never pasted into this public repo) —
update it when the vault, session, grant, pool, or ingest-fetch designs change, and re-request
CISO review on the changing PR.

**Revision 2026-11-03 (post-BYOP re-homing):** users no longer supply Usenet
providers, indexer keys or NZBs. NNTP fetching uses service-owned backend
accounts (ADR 0014) and the cache is a single shared popularity cache
(ADR 0013). §1–§3 below are re-homed accordingly: the credential vault now
protects pool service credentials, the SSRF/indexer/NZB fetch guards sit on
the admin-ingest boundary, and there is no user-facing credential endpoint
to attack. The `/v1/vault` route and its test paths are removed in current
code and return the ordinary unknown-route plain 404 (pinned by
`retired_vault_routes_are_plain_not_found_without_side_effects` in
`workers/api/src/handlers.rs`); vault-write descriptions below are historical,
not a reachable credential surface. Retained legacy encrypted rows still
require envelope/KEK controls until purge. Per-user pool keying remains an
implementation record pending pool alignment; target behaviour follows
ADR 0013/0014. CISO re-review is requested on
the revising PR per the standing rule above, and again on the pool
implementation PRs (§8 gate).

## 1. Scope and assumptions

**In scope:** service pool credential vault, accounts/auth (passkeys + email magic link),
sessions, signed stream grants, backend pool budgeting/isolation, public-repo hygiene.

**Decided stack (not re-litigated here):** Rust `workers-rs` → `wasm32` for ALL
backend Workers incl. Durable Objects; `crates/nntune-core` and the velmora engine it re-exports at a pinned git `rev` (native + wasm32);
SvelteKit `adapter-cloudflare` frontend; PlanetScale Postgres via Hyperdrive for
ALL relational data (no D1); R2 caches; Queues/Workflows; KV; Analytics Engine;
Containers for batch only.

**Assumptions (if one breaks, this model is stale):**

1. The repo is **public**: no secrets, no `TOG-*` ids, no internal hosts, no agent
   names in any public text (commit, PR, issue, comment, doc).
2. Secrets live only in GitHub Actions secrets, Cloudflare (Worker secrets /
   Hyperdrive), or a private operator secrets store. Never in code, logs, or error bodies.
3. Users supply no Usenet provider, indexer key or NZB. Provider credentials
   are service-owned pool accounts (ADR 0014), created and rotated by the
   operator through an admin-only path; we are the owner-operator of those
   credentials and of the abuse/quota risk they carry.
4. Transport is TLS-everywhere; Cloudflare edge + Postgres require TLS.
5. The KEK (key-encrypting key) lives as a Cloudflare Worker secret, never in the
   repo, never logged, rotatable (see F-VAULT-02).

## 2. Assets and trust boundaries

| # | Asset | Where it lives | Worth to attacker |
|---|---|---|---|
| A1 | Service pool provider credentials (host/port/TLS/user/pass per account) | Pool vault rows in Postgres (envelope-encrypted, ADR 0014 `secret_ref`) | Abuse of the service's paid accounts (quota theft, provider bans), catalogue-wide streaming/ingest outage; no user credential corpus exists |
| A2 | Service/admin indexer configuration (URL + API key, if configured) | Service configuration (envelope-encrypted if stored) | Paid indexer quota theft; SSRF pivot at the admin-ingest boundary |
| A3 | Session tokens / signed cookies | Client cookie + server session row | Account takeover. Sessions reach no credential material: there is no user-facing credential endpoint (pool credentials are admin-only) |
| A4 | WebAuthn credentials | Authenticator + stored public key | Account takeover if registration is spoofable |
| A5 | Magic-link tokens | Email in transit + single-use row | Account takeover if predictable/leaked |
| A6 | Signed stream grants | URL/token presented to stream Worker | Free/anonymous content fetch; confused-deputy pool use |
| A7 | Audio/artwork cache (R2) | R2 bucket | Copyright-adjacent exposure; a bad curated match or poisoned fill serves wrong bytes to every listener (the accepted ADR 0013 trade, gated at ingest/fill verification) |
| A8 | KEK / DEKs | Worker secret (KEK); wrapped DEK per pool account row (legacy per-user rows until purge) | Total pool-credential compromise |

Trust boundaries: browser ↔ edge; edge ↔ Worker; Worker ↔ Hyperdrive/Postgres;
Worker ↔ Durable Object (pool); Worker ↔ R2/KV/Queues; CI (public logs) ↔
everything — **CI logs are attacker-readable: they must never contain secrets.**

## 3. Service pool credential vault (STRIDE)

Design under review (re-homed 2026-11-03): envelope encryption — per-account
DEK, KEK from Worker secret; pool credentials (ADR 0014) never logged, never
returned by any API, created/rotated only through an admin-only path and
decrypted in memory at connection time; health probes exercise accounts via
the pool's `health` budget class. The BYOP-era user vault endpoints have
been removed; retained per-user ciphertext rows still await credential purge.
The mitigations below state the target for pool credentials. Shared envelope
and KEK-rotation controls continue to protect retained rows and backups until
purge/retirement; removal of a route does not retire a key or authorize
reusing user-bound ciphertext as service credentials. Historical save/test
validation is not evidence of a currently reachable vault writer.

| Threat | Attack | Mitigation (required) |
|---|---|---|
| Spoofing | Attacker (incl. any ordinary user session) calls the credential admin path or a removed legacy vault endpoint | No user-facing credential endpoint exists in the target surface; the admin path requires admin authorization on EVERY operation, and authorization precedes any existence signal (no account-id oracle — cf. v1 avatar-oracle lesson). Retired `/v1/vault` and test paths return ordinary unknown-route plain 404 without credential reads, writes or tests; historical owner-scoped vault authorization is not a live endpoint |
| Tampering | Ciphertext swapped between rows; KEK confusion across envs | AEAD (AES-256-GCM) with per-row nonce + associated data binding the domain separator and the row owner — pool account id for pool rows, `user_id` only for legacy rows until purge (plus the KEK version on the DEK wrap; exact tuples in `kek-rotation.md` §1, extended to pool subjects before any pool row is written); KEK version column; staging and prod KEKs never shared; copying a pool ciphertext to another account must fail decryption |
| Repudiation | Silent pool credential overwrite/rotation or cap change | Audit log: pool account create/disable/cap-change/credential-rotation events (actor/when/source/result — NEVER the secret), per ADR 0014 attribution; no log line may contain credential material |
| Information disclosure | SQL dump, log leak, error echo, backup exposure | Envelope encryption at rest; parameterized queries only; generic errors; health probes and any admin test return boolean/health class only, never provider banners; credentials never exposed to users or clients; backups inherit encryption (ciphertext only) |
| Denial of service | Admin-path hammering; credential retry storms getting pool accounts banned; probe floods starving playback | Rate-limit the admin credential path (shared store, not in-memory — serverless); probes run only in the capped `health` budget class with dial + total timeouts and can never borrow the `stream` reserve (ADR 0014); an auth failure quarantines the account and NEVER retry-loops credentials — repeated bad logins are how shared accounts get banned, which would deny service to every listener |
| Elevation | SSRF at every pool dial (and any admin connection test): an operator-configured pool host/port — via config compromise, typo, or post-configuration DNS change — aimed at internal targets. The host is no longer user-supplied, but it stays hostile input: configuration is not validation | **SSRF guard (F-VAULT-01, dial-time invariant):** the check runs on EVERY provider connect, not only at save/test time — a hostname's DNS can change after it is saved. Allowlist scheme/host shape and NNTP ports (119/563 plus documented alternates only); resolve ALL DNS records and reject loopback/link-local/private/unique-local (v4+v6); forbid redirects; dial timeout; pool Worker carries no private-network or service bindings; treat provider host as hostile input. **Pinning is required (one position — ADR 0008, §6, `authorize_pool_dial`):** the transport dials the validated hostname (the runtime resolves it for routing and uses it for TLS SNI/certificate checks — an IP-literal dial verifies the certificate against the address and fails every hostname-only certificate) at the vetted allowlisted port; never a second DNS lookup of our own. No connected-peer check exists at the socket layer: workerd reports the dial string itself as SocketInfo.remote_address for outbound sockets, so the probe cannot vet the peer IP — containment is the fresh dial-time resolve-ALL plus private-range rejection immediately before the probe, the allowlisted port, timeouts, and no application bytes exchanged. **Accepted residual (decision), narrow:** ONLY transports that force hostname re-resolution (no IP-dial API) fall back to re-resolution; that DNS-rebinding TOCTOU gap is contained by the per-dial private-range rejection + port allowlist, not eliminated |
| Elevation | SSRF at Newznab indexer fetch: a service/admin-configured indexer base URL fetched server-side at the admin-ingest boundary (same fetch shape as the vault guard; no user can supply one) | **F-INGEST-01 validator + fetch policy model (no fetch-time runtime enforcement exists in this tree):** `IndexerConfig::validate` (`workers/api/src/vault.rs:228-290`) requires HTTPS-only, refuses embedded userinfo (including empty/obfuscated `@` in the authority), fragments, and explicit non-443 ports (explicit `:278` and default-port URLs still validate), resolves ALL DNS records and rejects loopback/link-local (incl. the cloud metadata endpoint)/private/unique-local/CGNAT/multicast/reserved/documentation ranges (v4+v6, incl. IPv6 transition/special-use space); one forbidden record poisons the whole answer. It returns vetted addresses (pinned target) for port 443. Separately, `workers/ingest/src/indexer_fetch.rs` models a stricter fetch-time policy (https, no embedded credentials, 443-only, resolve-ALL rejection, a `PinnedRequest` carrying vetted addresses + SNI host to a transport trait, supplied-delay deadlines of 5000 ms dial / 15000 ms total, library-only stable codes with 4xx/504/502 mappings, and a host-only log extractor). That module is **not** live enforcement: nothing outside tests calls it, no non-test resolver/transport implements its traits, it performs no DNS/TCP/TLS dial and no cancellation (its buffered `RawResponse` and supplied delays are checked only after the synchronous transport call returns, so wall-clock deadlines, streamed bounds and an actual TLS/DNS-pin boundary are undemonstrated), and no route emits its HTTP statuses or any decision log. **Required fetch contract (unchanged, not yet implemented):** refuse non-443 ports; resolve the host immediately before fetch and dial only those vetted addresses on 443 without another DNS lookup, retaining the hostname for TLS SNI/certificate checks and the Host header; forbid redirects. Required limits are a 5000 ms dial timeout and 15000 ms total timeout; guard blocks return 4xx, timeout 504, and upstream-status failures 502; logs carry host + code only after URL key redaction. **Unresolved discrepancy:** the model follows up to 3 re-validated redirects while this required policy (and the vault's `INDEXER_ALLOW_REDIRECTS = false`) forbids redirects. The model does not relax the required policy and is not approval to follow live redirects or to deploy an indexer fetch transport; any policy change needs an independent CISO disposition |
| Elevation | SSRF at NZB fetch-from-URL: an admin-supplied NZB URL fetched server-side at ingest (users never submit NZBs or NZB URLs; any user-facing URL acceptance is out of model entirely) | **F-INGEST-02 planned fetch-from-URL contract (no route or transport exists in this tree):** require HTTPS, no embedded credentials, port 443 only, and exact-match host allowlist with deny-all default; resolve ALL DNS records and reject loopback/link-local (incl. the cloud metadata endpoint)/private/unique-local/CGNAT/multicast/reserved/documentation ranges (v4+v6, incl. IPv6 transition/special-use space) even for allowlisted hosts — check IP literals directly without DNS; allow at most 3 redirects, re-validating each hop and never fetching forbidden, downgraded, or off-allowlist targets; for the initial request and every redirect hop, dial only the vetted addresses from that hop's validation with no second DNS lookup, retaining the hostname for TLS SNI/certificate checks and the Host header; enforce 10000 ms total timeout, return no partial bytes, cap fetched bodies at 2 MiB, map guard blocks to 4xx, timeout to 504, upstream-status failures to 502, and log host + code only (never the full URL). The existing 2 MiB cap applies to direct XML upload intake, not URL fetching; the fetch limit must be implemented separately

Key rules: KEK rotation is designed day one (versioned keys,
version-pinned decrypt, online re-wrap job — F-VAULT-02, normative design
in `kek-rotation.md`, which must grow pool-account subjects before the
first pool row is written); DEK per pool account, never hard-coded; legacy
per-user DEKs are destroyed with their rows by the credential-purge
migration (purge order and KEK retire follow `kek-rotation.md`); no
credential in Analytics Engine, KV, R2, Queues payloads, or error bodies. The KEK
re-wrap follow-up migration (F-VAULT-03, normative design in
`kek-rotation.md` §§2, 6, 8) adds `rewrapped_at` + a `kek_version`
index: re-wrap passes stamp `rewrapped_at` per row (migration 0015;
`rewrapped_at` is the authoritative re-wrap marker and `updated_at` is
no longer the re-wrap signal) and per-version counts drive the retire gate.

## 4. Sessions, passkeys, magic links (STRIDE)

| Threat | Attack | Mitigation (required) |
|---|---|---|
| Spoofing | Session theft / fixation; WebAuthn registration hijack | Signed cookies (`httpOnly`, `Secure`, `SameSite=Lax` minimum), server-side session row, freshness-gated privilege changes (re-auth + new session id — see Elevation row); WebAuthn RP ID pinned to the real origin; challenge single-use + short expiry |
| Tampering | Cookie editing; magic-link reuse | Cookies are signed (secret from env, never code); magic-link tokens are cryptographic-random (≥128-bit), hashed at rest, single-use, ≤15-min expiry |
| Repudiation | Disputed logins | Audit log: login/register/magic-link issue+consume/session revoke/account-email change (who/when/result) |
| Information disclosure | Session/token leak via logs or error pages | No token material in logs or error bodies; login errors are generic ("check your email") — no user-enumeration oracle |
| Denial of service | Magic-link email bombing; auth-endpoint hammering | Strict rate limits on auth endpoints (shared store), email-send cooldown per address; invite-code gate if abuse appears |
| Elevation | Fixed/forever sessions; leaked logout; stale session used for a privilege change; account-email takeover (there are no passwords — whoever controls the account email controls the account via magic link, so changing it is the main takeover/persistence path) | Bounded `maxAge`, rotation, explicit revoke-all on passkey add/remove; every endpoint re-checks authz, not just auth. **Email change requires** fresh passkey authentication (or confirmation via the OLD address), notification to the old address with a revert link, and revocation of ALL sessions plus outstanding magic links; the change is audit-logged (see Repudiation row). **F-SESS-01 historical vault consumer:** former vault writes enforced a 600 s freshness window measured from immutable `created_at`; stale-but-valid sessions returned `reauth_required` (401), while dead sessions returned the generic auth 401 (`{"error":"check your email and try again"}`), never the reauth code. Those writers are now removed. `POST /v1/session/reauthenticate/start` and `/finish` bind a fresh passkey assertion to the authenticated session's user. The finish handler calls `reauthenticate_session` with the credential's verified owner id; the store conditionally revokes the old row and inserts the replacement atomically, and only returns the new cookie after commit. The legacy BYOP vault-save flow was this gate's consumer (passkey reauthentication, then retry of the unchanged tested configuration); with the per-user vault retired, the freshness gate and session-bound reauthentication stand as the general privilege-change mechanism, and vault-write freshness enforcement is historical, not a current route consumer. `login_finish` and `magic_finish` remain independent sign-ins. |

## 5. Signed stream grants (STRIDE)

Stream Worker serves Range requests over one shared, curated collection
(R2 popularity cache first, then NNTP through the backend provider pool;
ADR 0013/0014). The signed grant is the only serve authorization: it is
minted at the API issuance gate only after entitlement
(plan/subscription) checks, binds user + track (the merged grant
module's v2 payload, `user_id|track_id|play_id|lease_epoch|exp_unix`,
also carries the play id and lease epoch, with v1
`user_id|track_id|exp_unix` retained as legacy; the merged play route
requires a v2 grant — a grant carrying no play id is refused `401`),
and is verified before any source is touched. Cache presence is never
authorization and its absence is never a denial. Collection bytes are
shared and content-addressed, not
per-user — ADR 0013 superseded ADR 0003's per-user own-provider grant
layer on 2026-11-03 — so the per-user security state is the metering
key: delivered-byte intervals keyed `(user, track, play)`.

| Threat | Attack | Mitigation (required) |
|---|---|---|
| Spoofing | Forged or replayed grant | Grants are MAC-signed (server key) and bound to `user_id` + track id (merged v2 payload `user_id|track_id|play_id|lease_epoch|exp_unix`: also `play_id` + lease epoch; v1 retained as legacy, and the play route requires v2). **F-GRANT-01 status (implemented in the merged grant module, `workers/stream/src/grant.rs`):** the production-intended issuer `issue_at` clamps the requested lifetime to 900 s (`MAX_GRANT_TTL`); the raw signer `issue` intentionally accepts an arbitrary expiry for tests and offline tooling and does not clamp. `verify` rejects a validly signed, unexpired grant whose remaining lifetime (`exp - now`) exceeds 900 s + 60 s skew (`CLOCK_SKEW_SECS`; 960 s total) as `TtlTooLong`; `now >= exp` remains `Expired`, and skew never revives an expired grant. Contract coverage: `workers/stream/tests/grant_ttl_contract_acceptance.rs`. This states merged module behavior only — it is not evidence of deployed end-to-end enforcement, a staging/production pass, or that every caller uses `issue_at`; applicable implementation PRs still pass §8 |
| Tampering | Grant edited to another track/user | MAC covers ALL grant fields; any field change invalidates |
| Repudiation | Disputed fetches for metering | Metering events keyed to authenticated grant (Analytics Engine carries ids, never secrets); delivered-byte intervals are reported per range response and accounted under `(user, track, play)`, so a disputed fetch resolves to one authenticated play, not to shared-cache state |
| Information disclosure | Grant URL leaks (logs, Referer) | Grants travel in `Authorization` header or POST body, never query strings. Collection cache keys are shared and content-addressed, never namespaced per user (ADR 0013 superseded the per-user rule on 2026-11-03): the invariant is NEVER serve bytes without a verified grant, and NEVER serve bytes for any track other than the one the verified grant binds. Cached bytes carry no per-user provenance to leak — every object was fetched by the service from a curated source and hash-verified before publication — so the cross-user risk is an unentitled or wrong-track serve, carried by entitlement checks at issuance and grant/track equality at verification; a poisoned global mapping would reach every listener, so ingest match/verify gates plus pre-publication hash verification are the poisoning controls. **Browser media elements** (plain GET + Range, no custom headers): playback auth uses EITHER a fetch/MSE player sending the `Authorization` header, OR a path-scoped, short-TTL, `HttpOnly`/`Secure`/`SameSite=Lax` grant cookie minted alongside the signed grant — never a signed query-string grant; `Referrer-Policy: no-referrer`; logs scrub grant bytes |
| Denial of service | Grant minting loop; Range-abuse on origin | Mint rate-limited; Range clamped; R2 absorbs repeats; per-user concurrency cap in pool |
| Elevation | Grant for track X used to fetch track Y, or to drive the backend pool beyond the entitled play | Grant audience binds worker + user; grant/track equality is verified before any R2 or NNTP source contact, and the backend pool (ADR 0014) fetches only the grant-bound track's curated source — a grant never selects a provider account or another track's source |
| Spoofing or tampering | Forged Sonari completion reaches the API through the public Stream hostname | Stream forwards only the exact completion `POST` without a query string through the fixed API binding. It refuses redirects and caps the original signed body at 4096 bytes. The API authenticates the raw body and checks timestamp freshness before any owner-scoped job lookup. The notice can make the matching owner's job due for its normal Sonari status check. |

## 6. Multi-tenant pool isolation (STRIDE)

Streaming Worker + NNTP pool. **Target (ADR 0014):** a per-account lease
Durable Object budget over shared service accounts — isolation between
users comes from per-user stream leases/entitlement, work-class budgets
and the grant checks below, not from per-user provider credentials (none
exist). Rows that describe the current per-user DO keying and vault lookups
are implementation record until the pool implementation replaces them;
that PR re-verifies this section in full under the §8 gate.

| Threat | Attack | Mitigation (required) |
|---|---|---|
| Spoofing | User A drives streams under user B's entitlement | Stream leases/grants are derived from authenticated `user_id` and re-validated inside the pool path; pool connections themselves are shared service resources leased by work class (ADR 0014), so what must never cross users is the lease/grant/metering identity, not the socket |
| Tampering | Queue/job for user A processed under user B's identity or entitlement | Every ingest/stream job carries authenticated `user_id` for entitlement/metering; pool account selection happens server-side by work class (ADR 0014), never from client-supplied fields — there are no per-user credentials to mix up |
| Repudiation | Disputed provider usage / plan overage | Per-user metering (Analytics Engine) on pool dials + bytes; plan limits enforced before dial |
| Information disclosure | Pool creds leak into pool logs/errors; NNTP banners echo secrets | Pool never logs credentials; provider errors mapped to generic codes before leaving the DO; each account's `max_connections` is a hard ceiling enforced by lease, not a target |
| Denial of service | One tenant exhausts shared egress / provider connection cap | Per-user connection + rate caps (plan-tiered); per-user queues so one tenant's backlog never blocks another; total timeouts on every NNTP op |
| Elevation | Tenant escapes pool to read pool credential rows or another tenant's data | No tenant-reachable credential read path exists; credential decryption happens only inside the pool dial path for the selected account, and tenant data stays owner-checked inside the DO call path too — defense in depth, not edge-only |
| Elevation | Pool dials a provider host whose DNS changed after save (save-time check bypass) | The §3 SSRF guard is a dial-time invariant: enforced on every connect inside the DO (resolve all records, reject private/reserved, NNTP-port allowlist); DNS-rebinding residual accepted, see §3. **Pinned NNTP endpoint gate coverage (landed state, velmora `crates/velmora/src/pinned_transport.rs` — TLS-first + `ALLOWED_NNTP_PORTS` `[119, 563]`, no DNS):** all three non-test dial sites in `workers/stream/src` are gated. The wasm pool dial sites dial through `WorkerTransport::connect_pinned` — `NntpPool::probe` via `connect_pinned` (`workers/stream/src/runtime.rs:530`) and `NntpPool::body` via `connect_pinned` (`workers/stream/src/runtime.rs:565`), pinned by `workers/stream/tests/runtime_dial_pinned_acceptance.rs` (`NntpClient::connect(transport, &config)` at `workers/stream/src/runtime.rs:532` and `workers/stream/src/runtime.rs:567` handshakes over the already-pinned transport, not a second dial). The native play dial (`NntpClient::connect_with_deadline` on `server_addr`, `workers/stream/src/play.rs:564`) funnels through the shared gate in `connect_with_deadline` (`workers/stream/src/nntp.rs:115`): a non-loopback dial (`!is_loopback`, `workers/stream/src/nntp.rs:120`) on an off-allowlist port is refused before any TCP dial via `validate_nntp_endpoint` (`workers/stream/src/nntp.rs:132`; `TcpStream::connect_timeout` at `workers/stream/src/nntp.rs:145` is unreachable on refusal) with the shared `transport_port_not_allowed` code (`TransportRejection::code`, velmora [crates/velmora/src/pinned_transport.rs:83-88](https://github.com/TogetherWeOwn/velmora/blob/c5e79d617896490a47d577a9b062cd0010e0bc8a/crates/velmora/src/pinned_transport.rs#L83-L88)). The seam carries only a `SocketAddr` — no TLS/acknowledgment input — so the checked config is synthetic with TLS asserted (`tls: true`, `workers/stream/src/nntp.rs:121-131`), keeping the port verdict unmasked by the TLS-first order; loopback stays exempt as the ephemeral-port synthetic-NNTP harness. TLS is still neither provided nor enforced at this seam (plain `TcpStream::connect_timeout`, `workers/stream/src/nntp.rs:145`). Pinned by `workers/stream/tests/native_play_dial_endpoint_policy_acceptance.rs` (pre-dial refusal proven by a tripwire listener observing no connection). The gate performs no DNS and replaces neither save-time validation nor the §3 resolve-ALL + private-range rejection (`ProviderConfig::validate`, `workers/api/src/vault.rs:192`; `authorize_pool_dial`, `workers/api/src/vault.rs:177`); the vault's plaintext acknowledgment lifts the gate's TLS check only, never the port list. Typed surfacing of the native refusal through the play error taxonomy (dedicated refusal variants, non-retryable envelope, never quarantined) is follow-up PR #612. |

## 7. Public-repo hygiene (verified 2026-10-13, re-verified 2026-10-15
after the main merge: merge-queue `TOG-*` comments removed, two-layer
gitleaks pin negative-tested, lint covers binaries and rejects tracked
artifacts)

Verified against main post-merge (required checks report on
`merge_group` too, so the queue cannot land an un-scanned head):

- `gitleaks` full-history scan is a required check; on PRs the base-branch
  policy is enforced in TWO layers, because gitleaks reads
  `<source>/.gitleaksignore` from the scanned checkout IN ADDITION to
  `--gitleaks-ignore-path` (flag-pinning alone was reproduced bypassable
  with 8.30.1: key commit + fingerprint-ignore commit exits 0). Layer 1:
  `--gitleaks-ignore-path` points at a base-ref extraction (empty when the
  base has no ignore file). Layer 2: the checkout's own root
  `.gitleaksignore` is overwritten from the base ref (or deleted when the
  base has none) before the scan — history reads git objects, so this
  hides nothing. Negative-tested locally with the pinned 8.30.1 binary
  and the workflow's exact flags: bypass commit exits 0 without layer 2,
  1 with it. A PR-added ignore therefore takes effect only after merge,
  and the merge required this scan to pass. A PR touching the ignore file
  raises a warning annotation for reviewers. Inline `gitleaks:allow`
  comments never suppress findings (`--ignore-gitleaks-allow`; note: the
  flag stops suppression, it does not turn allows into failures — an
  allow comment on a real leak still reports the leak). ✅
- All workflows declare least-privilege `permissions:` (`contents: read`,
  plus `pull-requests: read` where the title must be read); the only write
  scopes are `security-events` (codeql) and `issues`/`pull-requests`
  (pr-size labels). ✅
- No `pull_request_target` anywhere (privilege-escalation vector banned). ✅
- `actions/checkout` (and all other actions) pinned by SHA. ✅
- `.gitignore` covers `.env*` (with `!.env.example` kept), `.dev.vars`,
  `.wrangler/`, dumps, plus `__pycache__/` and `*.pyc`/`*.pyo` (bytecode
  embeds absolute build paths — the `public-text` lint reports tracked
  artifacts as `binary-artifact`). ✅
- `CONTRIBUTING.md` bans internal ids/links in public text. ✅

The hygiene findings below are implemented in this PR series (Dependabot
updates config, the `public-text` CI lint, the PR-template secrets
affirmation); their cards track review + merge, not future work. The vault
findings are normative designs the implementation PR must satisfy (§8 gate).

## 8. Vault + auth review gate (standing)

This is a standing CISO gate for implementation PRs that touch `auth`,
`secret`, `credential`, `vault`, `session`, `passkey`, `grant`, pool
isolation, migrations, or workflow permissions. This docs-only refresh records
requirements; it does not implement or prove them. The slice-1 vault core
(`provider_vaults` + envelope code) merged before the gate existed; its
retroactive items are the `kek-rotation.md` §8 follow-ups (follow-up migration,
`kek_by_version`, re-wrap job, staging drill, retire-after). The §10 drill
was part of the historical vault design, not an active incident procedure. A CISO
verdict is required on each applicable implementation PR before merge. Normal
flow never waits on CISO — ONLY these paths do. The verdict checks, at the
exact implementation PR head:

1. Threat-model §3–§6 mitigations present for every touched path.
2. `gitleaks` + `Check` green on that head; full-history scan clean.
3. No secret, token, KEK, DEK, or credential in code, tests, fixtures, logs, or
   error bodies (fixtures use synthetic creds from the NNTP test-server fixture corpus).
4. Authz on every new endpoint (owner-or-permitted check; no existence oracles).
5. Migrations reviewed for secret handling (no plaintext backfill, no secret in
   migration output).
6. Workflow changes keep least-privilege permissions and no `pull_request_target`.
7. For implementation PRs touching auth, grants, or media: auth changes
   implement the §4 email-change rule (fresh auth, old-address notice +
   revert, revoke-all) and privilege-freshness gate (stale sessions rejected
   with the CISO-approved response; re-auth mints a new id with a single-row
   revoke); grant mint/verify honors the §5 TTL cap (clamp at issue,
   `TtlTooLong` at verify); media playback uses a §5 transport (header player
   or grant cookie, never signed query strings).
8. KEK retirement honors backup/PITR retention (`kek-rotation.md` §5,
   retire-after date). Report suspected or confirmed exposure privately via
   [SECURITY.md](../../SECURITY.md) and use only separately authorized
   containment for active consumers. Record any unavailable containment
   procedure as an open gap in the private incident record. Neither routine
   rotation nor the historical vault design (`kek-rotation.md` §10) is active
   compromise containment.

## 9. Findings index

| Id | Finding | Card |
|---|---|---|
| F-VAULT-01 | Dial-time SSRF guard for pool provider host/port (operator-configured since 2026-11-03; formerly the user-supplied `test connection` guard) | Paperclip child card (mapping in the threat-model card thread, never pasted here) |
| F-VAULT-02 | KEK rotation + versioning designed day one (re-wrap job) | Normative design: `kek-rotation.md`; tracking on the Paperclip child card (see above) |
| F-VAULT-03 | KEK rewrap follow-up migration: `rewrapped_at` + `kek_version` index; per-version progress counts | Normative design: `kek-rotation.md` §§2, 6, 8; tracking on the Paperclip child card (see above) |
| F-SESS-01 | Privilege writes enforce 600 s freshness and return `reauth_required` (vault writes were the original case; those routes are now removed); passkey reauthentication is session-bound and atomically replaces only the proven user's current row | Implemented by `POST /v1/session/reauthenticate/start` and `/finish` |
| F-GRANT-01 | Play-grant TTL cap: production-intended `issue_at` clamps to 15 min (900 s); raw `issue` does not clamp; `verify` rejects over-cap grants (`exp - now` > 960 s) as `TtlTooLong` and `now >= exp` as `Expired` | Implemented in `workers/stream/src/grant.rs`; contract tests in `workers/stream/tests/grant_ttl_contract_acceptance.rs` (merged module behavior, not a deployment claim) |
| F-INGEST-01 | Indexer validator (`workers/api/src/vault.rs:228-290`): HTTPS-only, userinfo/fragment/non-443 refusal, resolve-ALL + private-range rejection, vetted target. Indexer fetch policy **model** (`workers/ingest/src/indexer_fetch.rs`, tests only — no live resolver/transport, route, HTTP response or log): 443-only, pin-request shape, supplied-delay deadlines. Required live fetch contract still not implemented; model follows ≤3 re-validated redirects vs. required forbidden redirects — discrepancy unresolved, policy change needs independent CISO disposition | Paperclip child card (see above) |
| F-INGEST-02 | Planned NZB fetch-from-URL SSRF guard (no route/transport here): exact-match allowlist, resolve-ALL + private-range rejection, pinned target (no second DNS lookup), ≤3 re-validated redirects and timeout; separate fetch-body cap (current 2 MiB cap covers uploads only) | Paperclip child card (see above) |
| F-HYG-01 | Dependabot updates config (alerts ≠ updates) | Paperclip child card (see above) |
| F-HYG-02 | CI lint banning internal ids/hosts/agent names in public text | Paperclip child card (see above) |
| F-HYG-03 | PR-template secrets affirmation checkbox | Paperclip child card (see above) |
| F-DEL-01 | Account-deletion fence gaps (required by ADR 0002 rule 3, not yet implemented): auth/session writers carry no fence in either state — the `scheduled`-only bound lands with the cancel-deletion and executor slice; no stream production sink executes yet (the `stream_play_ledger` INSERT statement itself is fenced in-statement with select+probe disambiguation, plus the in-memory `UsageLedger::record_fenced` mirror) | Paperclip child card (mapping in the threat-model card thread, never pasted here) |

V1 lessons carried forward: per-user resource authorization precedes lookup (no
existence oracles — cf. avatar-oracle fix); every credential-adjacent finding
gets a card with exact head, never a bare comment.

## 10. Demo-media surfaces (no handler auth by design)

`apps/web` serves `/demo/player` and `/api/demo/{audio,artwork}` (plus
`/api/demo/` 404-probe paths used only as broken-image fixtures). The web
hook denies signed-out visitors by default (`GUEST_ROUTES`), so they are
member-only, but the handlers themselves do no auth. This is intentional,
not an auth gap, and holds ONLY while every bullet below stays true:

- Synthetic bytes only: the audio handler serves deterministic PCM WAV
  bytes synthesized in `demoMedia.ts` (`?track=<id>` selects among
  allowlisted salts; unknown ids serve the default stream); the artwork
  handler serves a constant placeholder SVG (the R2 object is
  "missing"). No provider dial, no R2/cache read, no vault, session,
  or grant lookup.
- No credential or identity surface: the routes accept no session,
  token, grant, or credential input and emit no authenticated bytes.
  Range handling slices the synthetic body; nothing reflects free-form
  request input into bodies or headers.
- Smoke-test scope only: the player page exists for seek-storm and
  artwork-fallback smoke tests. Real playback must use the §5 grant
  transport (header player or grant cookie, never signed query strings)
  and must never be pointed at these routes.

**Invariant violations** (treat as security findings requiring a CISO
disposition before merge): serving library, cache, or R2 bytes from a
demo route; reading or forwarding credentials, sessions, or grants
there; reflecting request input beyond the allowlisted `track` salt
selector and byte-range slicing; or wiring real user playback through
these routes. Any such change moves the route out of this section and
under §§4–6.

## 11. Web security-header posture (static headers + nonce CSP)

`apps/web` applies `SECURITY_HEADERS` (`src/lib/security/headers.ts`) to
every response from the `handle` hook (`src/hooks.server.ts`, `set` not
`append` so a route can never weaken or duplicate them), and emits the
`Content-Security-Policy` from SvelteKit's `csp` option
(`vite.config.ts`), which owns the per-request nonces. Unit coverage in
`src/lib/security/headers.test.ts`; header + no-violation coverage on
public pages in `tests/security-headers.spec.ts`. The entries below are
trust assumptions, not header documentation: each states what would
violate it.

- **Nonce CSP, no `unsafe-inline`/`unsafe-eval` on scripts.** `csp`
  runs in `mode: 'nonce'`: every inline script/style SvelteKit emits
  carries a per-request nonce. `script-src` is `'self'`-only (no
  `unsafe-inline`, no `unsafe-eval`); style *elements* stay nonce-only
  while `style-src-attr 'unsafe-inline'` covers style *attributes* only
  (the `app.html` wrapper, Svelte `style:` directives), which nonces
  cannot; `script-src-attr` allows exactly one inline handler via
  `unsafe-hashes` plus its pinned hash
  (`sha256-7dQwUgLau1NFCCGjfn9FsYptB6ZtWxJin6VohGIu20I=` for the Svelte 5
  SSR `onerror="this.__e=event"` capture on the artwork `<img>`
  fallback). `default-src`/`base-uri`/`form-action` are `'self'`,
  `object-src` is `'none'`, `frame-ancestors` is `'none'`,
  `img-src` is `'self'` + `data:`/`blob:` (artwork sources),
  `media-src`/`connect-src` are the `cspSources` allowlist only. **Violated
  by:** adding `unsafe-inline`/`unsafe-eval` to `script-src`; widening
  any directive to a wildcard or to an origin that serves
  user-controlled bytes, user data, or credentials (an allowlisted
  origin becomes a script/data exfiltration path); adding a second inline
  handler without a hash review (recompute the hash after a Svelte
  upgrade if the artwork fallback tests fail).
- **HSTS without preload (reversible, separate decision).**
  `Strict-Transport-Security: max-age=31536000; includeSubDomains` with
  deliberately no `preload`: preload submissions are hard to reverse and
  are a separate decision. **Violated by:** adding `preload` without that
  independent decision, or shortening/removing `max-age` so TLS
  downgrade protection silently lapses.
- **`Referrer-Policy: no-referrer` (load-bearing).** Magic-link tokens
  travel in the query string (`/auth/magic?token=…`, asset A5), so no
  outbound click or third-party subresource may ever leak them via
  `Referer`. **Violated by:** relaxing the policy (e.g. to `origin` or
  `unsafe-url`); adding a third-party subresource or outbound navigation
  that receives a `Referer`; or putting token/grant material in query
  strings on any new flow (signed stream grants already travel in the
  `Authorization` header, POST body, or grant cookie per §5, never query
  strings).
- **`Permissions-Policy` denies unused capabilities, never WebAuthn.**
  `camera=(), microphone=(), geolocation=()` turns off capabilities the
  app never uses; the policy must never mention
  `publickey-credentials-*`, or passkey signup/login (asset A4) breaks.
  **Violated by:** adding `publickey-credentials-get`/`-create`
  restrictions (breaks WebAuthn), or enabling a capability the app does
  not need (widens the compromise/request-forgery surface for no
  function).
- **Deny framing twice.** `X-Frame-Options: DENY` plus CSP
  `frame-ancestors 'none'` (defense in depth against clickjacking on
  auth/vault flows, assets A1–A5). **Violated by:** relaxing either side
  (`SAMEORIGIN`, `allow-from`, or a `frame-ancestors` origin list) so the
  login, magic-link, passkey, or vault pages become frameable. The one
  exception is `/embed/*`, the public share card: it holds no session
  data and its only action is a link that opens NNTune in a new tab, so
  `hooks.server.ts` drops both headers for that route id alone.
- **Fail-closed `cspSources` (misconfiguration throws at build).** Empty
  base URL means same-origin (`'self'` only). Anything else must be an
  absolute `https:` URL with any path stripped to its origin; a
  plaintext or malformed API base throws and fails the build instead of
  silently widening or corrupting the policy. SvelteKit's `csp` option is
  evaluated at build time, so `PUBLIC_API_BASE_URL` must be set in the
  build environment — a runtime-only override leaves the compiled CSP
  narrower than the client. `allowHttpLoopback` exists for local
  development only (`vitest`, `vite dev`, `svelte-check` against a local
  API worker); production builds always pass `false`, so any `http:` API
  base — loopback included — still throws. **Violated by:** catching or
  ignoring the throw, allowing `http:` in a production build, or relying
  on a runtime-only API-base override that the compiled
  `media-src`/`connect-src` does not cover (browser blocks the calls the
  client tries to make).

## 12. Account-deletion writer fence (fenced writers merged; auth/session bound and stream sink required)

Account deletion first marks `users.deleting_at` and records the
operation as `scheduled` with a 24-hour cancellable grace window (ADR
0002 rule 3, normative text in `docs/adr/0002-data-model.md`; persistence
contract in `workers/api/src/account_deletion.rs`). From the moment the
marker is set, no writer may create or restore that account's
user-owned state: every such writer carries the fence **in-statement**,
selecting through `FROM (SELECT id FROM users WHERE id = $n AND
deleting_at IS NULL FOR SHARE) AS writer_fence` (`WRITER_FENCE_USER_SQL`).
`FOR SHARE` conflicts with the scheduling `UPDATE users` (which needs
the row lock) but not with sibling writers, so the marker either waits
for an in-flight write or fences every later one — no writer can pass
the marker check and commit after the marker. A fenced write affects 0
rows; the caller disambiguates with the lock-free probe
(`ACCOUNT_DELETING_PROBE_SQL`, never the fence itself) via
`classify_fenced_write`: 0 rows + marker set is the typed fence
rejection, 0 rows + fence open (or user gone) stays not-found, and a
landed write is never reclassified.

Status at this head: the api vault/lease/library fences and the ingest
upsert fence below are merged; the auth/session `scheduled`-only bound
and the stream production sink are required by ADR 0002 rule 3 but not
yet implemented (tracked as F-DEL-01 in §9). Required controls are
labelled as such throughout — nothing below presents one as merged.

Fenced writers (account-owned creates/restores, api/ingest/stream):

- **Retired user-provider writers:** the user vault upsert, provider mint,
  delete and test-connection handlers and their store methods are removed.
  `/v1/vault` and its test paths return the ordinary unknown-route 404.
  Existing encrypted rows remain subject to KEK retention and rewrap rules
  until the separate forward purge migration; no new user credentials land.

- **api library genre/playlist mutations** (`workers/api/src/library.rs`):
  every create/update/delete statement carries the fence in-statement
  (user-initiated deletes are deliberately fenced — a 409 during grace);
  0 affected rows map via `fenced_write_outcome` to
  `LibraryError::AccountDeleting` (HTTP 409) when the probe shows the
  marker set, else `NotFound`.
- **ingest library upsert** (`workers/ingest/src/library.rs`): the write
  selects through the job owner's `users` row `FOR SHARE`; 0 rows map
  through `upsert_job_result` to the permanent `account_deleting`
  failure — never retried behind the delete.
- **stream usage-ledger / play-event write**
  (`workers/stream/src/meter.rs`, `workers/api/src/ledger.rs`): half landed
  (F-DEL-01) — the only INSERT for `stream_play_ledger`
  (`ledger_insert_statement`) now selects through `LEDGER_WRITE_FENCE_SQL`
  in-statement (`FOR SHARE` on the play owner's `users` row, pinned verbatim
  in the ledger tests), and a zero-row insert disambiguates via `SELECT` +
  `classify_fenced_replay` with the `ACCOUNT_DELETING_PROBE_SQL` probe (a
  stored row classifies as duplicate/conflict without consulting the probe,
  so healthy duplicates never read as `account_deleting`; no stored row with
  a closed fence is the typed `account_deleting`). The portable-core mirror
  (`UsageLedger::record_fenced`) already reports
  `RecordOutcome::AccountDeleting` and appends nothing, so a play can
  never repopulate a deleting account's ledger/event rows. No production
  sink executes the statement yet (`workers/stream/README.md`: metering "is
  not yet wired into the production `play()` path or production sinks";
  `UsageLedger` is an in-memory portable-core model, not a live Hyperdrive
  table) — that call-site wiring, and the play-event write, remain F-DEL-01.

Exemptions (bounded, ADR 0002 rule 3 — required, not yet implemented,
F-DEL-01): the auth/session writers needed to cancel during grace (new
`sessions` login rows, magic-link issue/consume, challenge/assertion,
sign-count updates, step-up begin/verify/consume, audit writes, rotation,
cancel-deletion) MUST be exempt ONLY while the account operation is in
`state = 'scheduled'` (the only state where cancel can win the
compare-and-set); once it is `running` those writers must be fenced like
any other. At this head those writers carry no fence in either state
(plain INSERTs in `workers/api/src/worker_entry.rs`; routes and execution
are later slices per `workers/api/src/account_deletion.rs`, and nothing
yet gates on `delete_operations.state`) — the bound lands with the
cancel-deletion and executor slice. The executor's own cursor/state
writes are exempt outright. Everything else fails closed.

Stable contract (`docs/api-errors.md` registry,
`workers/api/src/api_error.rs`): HTTP **409**, `code:
account_deleting`, **`retryable: false`** — "Nothing was written; do
not retry unchanged." The api worker owns the wire emission; ingest and
stream carry the same stable code as a permanent non-retryable
job/ledger outcome.

**Assumption violations** (each breaks this section; treat as a
security finding requiring a CISO disposition before merge):

- A create/restore writer without the in-statement fence — e.g. a new
  writer that skips `writer_fence`, splits the marker check and the
  write across statements (check-then-write TOCTOU), or gates on the
  lock-free probe instead of the locked in-statement subquery. Any of
  these lets a write commit behind the marker and repopulate state the
  erasure pass already swept.
- A fence that takes no lock (plain `deleting_at IS NULL` predicate
  without `FOR SHARE`): reopens the marker race the lock closes. The one
  exception is request-fulfilment publication (ADR 0002 rule 3): its
  unlocked early check is followed, after the inserts and in the same
  transaction, by the locked fence that decides.
- An exemption that outlives its bound (once the F-DEL-01 bound is
  implemented): auth/session writers exempt while the operation is
  `running`, any new exemption not tied to the `scheduled` state, or
  executor writes touching user-owned state beyond cursor/state.
  Post-grace logins, sessions, or step-up proofs on a doomed account are
  a takeover/persistence path, not liveness. (The current absence of any
  auth/session fence is the tracked F-DEL-01 gap, not a new violation of
  this section.)
- Fencing a pure removal path (the `delete_vault` inversion):
  `delete_vault` and the erasure executor's own cleanup must stay
  unfenced so erasure and cancel cleanup always land.
  (User-initiated library/playlist UPDATE/DELETE statements are
  deliberately fenced by design — a 409 during grace — and are not
  covered by this rule.)
- Replacing the 409 with any other shape: a retryable 5xx turns the
  fence into a retry storm behind a delete that never reopens (ingest
  must keep the permanent-failure mapping); a 404 misleads the client
  into recreate flows and conflates "fenced" with "not yours / no
  such row", breaking the §3 no-oracle shape; queuing a fenced write
  behind the delete violates fail-closed.

## 13. Future Worker deploy-lane rollback: trust assumptions (docs-only)

**Status (2026-12-07, owner decision): every merge to `main` deploys api,
mb, Stream and the web Worker to production directly through
`.github/workflows/deploy-production.yml`; there is no staging deploy and
no rollback automation — a bad release is fixed forward or reverted on
`main` ([Production deploys](../ops.md#production-deploys)).
This section records trust assumptions only. It grants
no deployment authorization, creates no lane, and changes neither the
decided stack (§1) nor the standing review gate (§8).

**Open question for Security:** the procedure this section was written as
a trust companion to, `docs/ops.md` ("Future Worker deploy lanes: required
rollback evidence", items 1–6), no longer exists — the lane it described
is the one above, and it ships with no rollback mechanism. The
re-run/rollback trust reasoning below (actors, artifact integrity, secret
versions) describes a hypothetical redeploy-or-activate mechanism that may
no longer apply; it needs a Security pass to confirm, retire, or restate
against the current unconditional deploy, not a docs-only edit. Procedure
and trust boundary agree: a Worker rollback never restores data or the
state of connected resources (Hyperdrive config, KV/R2/Durable Object
contents, Access policies; cf. `docs/ops.md`: "Rollback is never a data
restore"). Whether it also restores secrets, vars, and binding/route/
migration declarations depends on the mechanism (items 2–3); the
`docs/ops.md` "code only" wording is that evidence rule's shorthand for
this boundary. Where they overlap, the evidence rule governs
what must be retained and this section governs what must be trusted.

**Rollback actor(s).** The only actor this note contemplates is the
identity permitted to Re-run the future Worker deploy workflow's
deploy/rollback job, acting through the repo's Cloudflare CI credentials
(secret names only, never values; scope recorded in `docs/ops.md`, "CI API
token + GitHub secrets"). Re-running is a privileged deploy action, not a
read-only operation: whoever can re-run that job can ship Worker code to
the target environment once the lane exists. Its reach is bounded by that
identity's GitHub permissions plus the CI token's Cloudflare scope, and by
the lane's own required gates on the exact head being (re)deployed. No
other actor — reader, commenter, or holder of an unrelated token — gains
any deploy capability from this note.

**What re-running an old-SHA deploy implicitly trusts.** Whichever
mechanism the future lane implements (redeploy of the prior known-good
source revision, or activation of the prior version), the rollback trusts
all three of the following at re-run time, not at the original deploy time:

1. **Artifact integrity.** That the old source revision is the same code
   that passed exact-head CI and review when it was the known-good
   version (prior version, SHA, deploy run, and health result recorded
   *before* the new deploy per `docs/ops.md` item 4); that a rebuild from
   that SHA is faithful to what was reviewed (toolchain/pinning drift can
   break this — hence the deployed-build identity check in `docs/ops.md`
   items 2 and 6); and that source control and the build path have not been
   tampered with since. A green rollback run alone does not prove the prior
   version is serving — the post-rollback health result plus the
   deployed-build identity do.
2. **Secret versions (mechanism-dependent).** A redeploy of the prior
   known-good source revision keeps the *current* Worker secret values
   and trusts the current secrets, KEK versions, Hyperdrive credentials,
   and Access policies — not the values in force at the old deploy.
   Activation of a prior version instead restores that version's
   snapshotted secret values, vars, and binding config as a unit (a Worker
   version snapshots code plus bindings — secrets are a binding type —
   plus vars and compatibility settings), so it can bring back a
   pre-rotation `VAULT_KEK_BASE64` / `VAULT_KEK_VERSION` or
   `SESSION_SECRET_BASE64` (read at `workers/api/src/worker_entry.rs`).
   Old code must tolerate current secret versions (e.g. KEK version-pinned
   decrypt, `kek-rotation.md`; the `kek_version` column is the only version
   signal the decrypt path trusts). A forward-incompatible secret change
   (new KEK generation retired, credential format change) can make a code
   rollback fail or misbehave even when the rollback run is green.
3. **Binding state (mechanism-dependent).** Activation of a prior version
   restores that version's binding targets, vars, and compatibility
   settings; a redeploy of an old SHA reapplies that SHA's Wrangler
   binding, route, and migration declarations. Neither mechanism restores
   resource state (Hyperdrive config, KV/R2 contents, Durable Object
   storage, Access policies), which stays current as inventoried in
   `docs/ops.md`. If the deploy being rolled back also changed any of
   these (or schema/stored data), the rollback evidence is incomplete until
   it states, per change, that the restored version is compatible with the
   current state or records that change's own rollback. Evidence records
   carry names, version identifiers, commit SHAs, and run/health-check URLs
   only — never secret values (CI logs are attacker-readable, §2).

**Explicit residual risk (accepted, not mitigated here):**

- Old code against current secrets/bindings/schema may be incompatible;
  fail-closed behavior is preferred but not guaranteed for every Worker.
- A rebuilt artifact may differ byte-for-byte from the originally
  deployed version if the toolchain is unpinned; without a
  deployed-build identity matched to the rollback target, serving state
  is unproven.
- The re-run capability itself is a deploy capability: anyone holding it
  can restore any recorded known-good SHA, including one predating a
  security fix. The mitigation is the lane's exact-head gates and the
  prior-known-good recording rule — not this note.
- Data written by the newer version persists after a code rollback;
  forward-only migrations in particular have no code-rollback path.
- Activating a pre-rotation version after a secret or KEK compromise
  rotation (`kek-rotation.md` §10, `session-secret-rotation.md` §6) undoes
  the rotation by restoring the exposed secret values; such versions are
  not rollback targets unless re-keyed first (e.g. `wrangler versions
  secret put`), and the `docs/ops.md` item 4 prior-known-good record must
  postdate the latest secret rotation.
- A first deploy has no prior known-good version, so rollback acceptance
  cannot be claimed for it (per `docs/ops.md` item 4); removal/disablement
  is a separate gated action.

## 14. Staging-only emailed-code retrieval seam (`POST /api/test-codes`)

The seam exists so the staging E2E can complete the real `/signup` form with the genuinely issued inbox-proof code; its gates are layered so that no single misconfiguration exposes a real account's code: capture writes the raw token to the migration 0018 outbox only when the explicit `QA_CODE_SEAM` staging flag is armed and the recipient is an `example.test` mailbox (RFC 2606 reserved, never routable, so no real user is ever captured — a deliberate narrow exception to the §4 "plaintext token never stored" invariant), retrieval additionally requires the staged `QA_AUTH_TOKEN` bearer under constant-time comparison and returns only an unexpired code for a well-formed synthetic mailbox, every other posture (flag off, bearer unstaged or wrong, real mailbox, miss, expiry) answers the indistinguishable unknown-route 404 or a names-only 401 with no mailbox, token, or gate detail, the handler is strictly read-only (it creates no users, challenges, or magic rows), and production — which never sets the flag or stages the bearer — serves the path as the API Worker's plain unknown-route 404, proven by the `qa_seam_absent_without_the_staging_flag` gate test (on `nntune.com` the web Worker answers any unauthenticated `/api/` path, real or invented, with the same generic 401 before the request reaches the API, so the seam is indistinguishable from an unknown route there too); residual risks accepted here are bearer brute-force without lockout (mitigated by the Cloudflare Access wall in front of staging plus a high-entropy token, not by this note) and plaintext test codes at rest in the isolated staging database (staging roles cannot reach prod per `docs/ops.md`).

The companion mint seam (`POST /api/test-accounts`, `qa_test_accounts`) shares those exact gates and postures (same flag, same constant-time `QA_AUTH_TOKEN` bearer, `example.test`-only, plain 404 or names-only 401 otherwise, no `OPTIONS` arm) and is the one seam that writes: it creates a fresh synthetic user plus one stored session row and returns that session token in the response body so the staging E2E can act as the account without a passkey ceremony. It never signs in to an existing account (an address that already has one is a fixed 422), never provisions a non-default plan, and audits every mint as `qa.test_account_mint`; production serves it as the API Worker's plain 404, proven by the `qa_mint_seam_absent_outside_the_staging_posture` gate test, and at the `nntune.com` edge it answers like any other unknown `/api/` path (a generic 401 without a session). The added residual risk is that a leaked `QA_AUTH_TOKEN` lets its holder create synthetic staging accounts, which carry no real identity and stay behind the Access wall.

PR preview sites (`ts-nntunev2-pr<N>`, built by `deploy_test_site.py`) arm this seam too, with the flag in their vars and a bearer generated per site at each deploy, held only as a Worker secret and removed with the site. The preview Worker (`test_site_app.mjs`) adds that bearer to `POST /api/test-accounts` and `POST /api/test-codes`, for requests that already passed the gateway's site key, so the bearer is never printed or held by anyone and a preview walk can finish the real `/signup` and `/login` email-code steps. The mint seam can also mint the account as an admin (`"role": "admin"`) so a walk can act as the owner; when the site names a request owner, the minted admin takes that id. The preview database is disposable and isolated from staging and production, so the added risk is that a holder of a site key can mint synthetic accounts, including admins, and read the codes issued to `example.test` mailboxes in that one preview. Production still never sets the flag. Previews also set `TEST_SITE_ORIGIN` to the site's own `workers.dev` origin, so the web Worker serves member pages there (still verifying the session through the site's own API); production and staging never set it, and any other value keeps member pages refused.

The same gate also exempts staging journey traffic from the per-IP auth budgets (`qa_rate_limit_exempt`, TWO-434): every journey spec runs from one CI runner IP, so a register, login or magic **start** for an `example.test` mailbox carrying the staged bearer under the armed flag skips the per-IP start budget (`auth.start_ip` and its burst pair) and the per-IP mail cap (`auth.mail_ip`). The exemption grants no identity and adds nothing a holder could not already do through the mint seam. The per-account start caps, the per-email magic-link budget and the global mail cap still apply. A routable mailbox spends both per-IP budgets even with the bearer, so a leaked staging token cannot create unbounded real-address user or challenge rows or mail real addresses past the cap (proven by `qa_bearer_exemption_never_covers_routable_mailboxes`). Because only a bearer holder can make the exempt and non-exempt answers differ, and the mailbox domain is chosen by the caller, this adds no account-existence oracle. Every other posture (production included) spends the ordinary budgets whatever `Authorization` header is presented, proven by the `qa_rate_limit_exemption_requires_armed_posture_and_exact_bearer` gate test.

## 15. Cross-member listening counts (`plays`, `monthly_listeners`)

Artist and album pages show how many times a track was played and how many members listened to an artist in the last 30 days, counted over every member's `stream_play_ledger` rows that served at least 30 seconds and are not marked in `private_plays` (the metered stream history behind `/v1/me/history`, so clearing listen-event history does not remove a member; deleting the account does, from the next read). The Daylist reads only the signed-in member's own rows of the same table. A count is shown only when at least `MIN_MEMBERS` (3, `workers/api/src/play_counts.rs`) distinct members stand behind it. The `HAVING count(DISTINCT l.user_id) >= 3` is in the SQL, so a row below the threshold never leaves the database, and no member id, timestamp or per-member figure is selected. A member adds at most one play per UTC day to a track's count, today's plays are left out, and both figures are rounded to the nearest 5. Without that, two accounts an attacker controls could make a member's exact repeat plays the difference between two reads, polling would show when someone finished a track, and two artists sharing recordings could be subtracted down to a cohort of one or two. What remains is the threshold edge: a count appearing tells a reader that at least three members, themselves included, played it. The pages are not edge-cached, so a member leaving takes effect immediately. A smaller floor, or a count computed in the Worker from per-member rows, would let a page reveal one member's listening; change both only with this section.
