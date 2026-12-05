# NNTune v2 observability runbook

This runbook covers the Cloudflare-hosted NNTune v2 app. It does not cover the legacy service or use an external uptime monitor. **The escape-detection kit is not live yet.** The current repository does not configure Discord alert rules, a two-minute health alert, five-minute user-flow synthetics, production synthetics, release-tagged error tracking, or an error-rate rollback action. Do not treat this runbook or a green CI run as proof of deployed monitoring.

## Launch telemetry

For each deployed Worker, read back its effective settings after deployment.
Require `redact_query_string`, invocation logs and full sampling. Where tracing
is enabled, send a safe request with a unique synthetic query marker and confirm
that a log and trace arrive without the marker. For a service-only Worker, use
its existing authorized caller. Inspect automatic subrequest spans as well as
the request span. Record the Worker and time window with the result, without
copying raw log records. Container stdout is configured separately from Workers
Logs because subprocess failures can include file and album details.

Web observability belongs to the `nntune-web` script, including while its
maintenance version serves traffic. The protected production web promotion
applies the reviewed `apps/web/wrangler.toml` block after every read-only gate
and verifies it before upload. A rollback keeps it; the next promotion reapplies
an unverified write. To switch Logs or Traces off, change the block and promote.

Automatic fetch spans can include outbound URL paths. The production API only
sends mail to the relay's fixed `/send` endpoint over HTTPS, refuses redirects
and sends the credential in the authorization header. Legacy ingest accepts
provider-supplied NZB and indexer URLs, which can carry credentials in their
paths. Its Worker uses invocation logs with query redaction while that outbound
path exists. The staging alert
consumer has a credential-bearing Discord webhook path. The retired YouTube
spike has no serving deployment.

The protected mail relay workflow applies full-rate logs and traces on publish.
For a serving relay, use its `observability-on` phase with the reviewed
`PRODUCTION_MAIL_RELAY_OBSERVABILITY_PIN` (Worker, deployment, version, build
and desired `enabled` state).
The settings update keeps the existing version and hostname. The matching
`observability-off` phase restores telemetry to disabled on the same live pin.

The web Worker adds the same-origin loader
[`rum-init.js`](../apps/web/static/rum-init.js) to every page it renders when
its runtime `CF_WEB_ANALYTICS_TOKEN` holds a 32-character hex site token.
Otherwise it adds nothing. The loader starts the Cloudflare beacon (Web Vitals
and single-page navigations), which strips queries, fragments and URL
credentials before it reports to `https://cloudflareinsights.com`. SvelteKit's
static fallback error document, used when the root layout fails, has no loader.

The same SPA configuration applies to login, signup, magic-link and invite
entry, and member and admin pages. Keep the existing `Referrer-Policy:
no-referrer` header. The app supplies only the site token and SPA option to
the beacon. Cloudflare's beacon handles URL sanitization in its payload.

The web app reads the token when an isolate starts, and Cloudflare may keep
isolates running across a binding-only change. A code upload starts fresh ones.

Production RUM for `nntune.com` is a
[production release task](../CONTRIBUTING.md#production-releases) on
`nntune-web`. Never run `wrangler secret put` or `secret delete` against
production: both deploy outside the protected workflow. The production web
upload always writes `CF_WEB_ANALYTICS_TOKEN` from the `production` Environment
secret `PRODUCTION_CF_WEB_ANALYTICS_TOKEN`, or `off` when unset. The rollback
verifier (`final-smoke-rollback.mjs`) also accepts that secret next to `ASSETS`.
The `nntune.com` site has automatic injection off, so pages carry one beacon;
staging uses the same site token. To switch production RUM on:

1. Set `PRODUCTION_CF_WEB_ANALYTICS_TOKEN` in the `production` Environment.
2. Run the protected production web promotion of a commit whose web Worker
   code differs from the deployed one, so no isolate keeps the old value.
3. Load public, signed-in, member and admin pages, using an Access-authenticated
   session for protected ones. Confirm one `data-cf-beacon` script per page, no
   CSP violations, and page loads and Core Web Vitals in Web Analytics. Open
   login, signup, and synthetic magic and invite links. Confirm the collector
   returns HTTP 204 and inspect the request body to verify the test credentials
   are absent.

To switch RUM off, clear the secret, promote a new commit and confirm that
pages carry no `rum-init.js` loader. Staging has no rollback verifier: from
`apps/web`, run `npx wrangler secret put CF_WEB_ANALYTICS_TOKEN --env staging`.

Read [Cloudflare Billable Usage](https://developers.cloudflare.com/observability/pricing/)
before release. Workers Logs and Traces share 50 GB of ingestion and 10 GB-month
of storage per account per billing cycle. Overage costs $0.25 per GB ingested
and $0.10 per GB-month stored. NNTune plans for about 6 GB of ingestion per month.

Start production Logs and Traces at head sampling 1.0 once their privacy checks
pass. Keep application logs to short structured fields such as route label,
version, status, duration, error class and trace or request ID. Keep bodies,
header dumps and credentials out. Trim log size first. Consider lower sampling
only for the high-volume Worker after a full day of measurements. Head sampling
also drops error invocations, so record error counts in Analytics Engine
independently of log and trace sampling.

After 24 hours of production telemetry, record measured ingestion in GB/day
for each Worker in the release thread and NNTune project log. Project the
combined monthly ingestion and compare it with the 6 GB planning share.

## Production HTTP 5xx alerts

The first HTTP 5xx response from a Worker pages ops Discord. Further responses from that Worker have a five-minute cooldown.
Run `proof` on green `main` with the staging `OPS_ALERT_WEBHOOK_URL` in the [protected workflow](../.github/workflows/production-worker-5xx-alert.yml). It checks attachment retention through redeploy, Discord acceptance after one 503 and cleanup. After failed cleanup, use [test-site-sweep](../.github/workflows/test-site-sweep.yml) with `only: ts-nntunev2-cx5xx` before a fresh staging proof.

Before arming, confirm release approval and estimate incremental cost from production invocation volume. Tail Workers are billed for CPU time. The consumer examines every invocation and calls the Durable Object only for HTTP 5xx responses. Include potential Durable Object overage in the estimate and flag projected spend above the approved project threshold. Keep Tail coverage unsampled so the first failure reaches Discord.

Set `PRODUCTION_5XX_ALERT_SHA` to the approved SHA and provision the protected production secrets `PRODUCTION_5XX_ALERT_API_TOKEN` (Workers Scripts Write), `PRODUCTION_CLOUDFLARE_ACCOUNT_ID` and `OPS_ALERT_WEBHOOK_URL`. Dispatch `arm` and verify attachments on API, Web, Stream, Dropbox and the mail relay. The same run attaches a disposable, bearer-protected workers.dev probe to the production consumer, sends one 503, verifies a fresh Discord acceptance receipt and deletes the probe. Record the run and receipt in the release log. A proof failure triggers rollback. Leave five minutes between production proof attempts for the probe's cooldown to expire.

After each production Worker deployment, read back its Tail settings and account for any newly deployed ingest or MusicBrainz Worker. Restore drifted coverage through the protected release process. For the baseline and post-release watch, filter Workers Logs to invocation records (`$metadata.type = cf-worker-event`). Record the readback interval, total HTTP responses and HTTP 5xx count for each Worker. An idle Worker has no response evidence for that interval.

## TWO Music playback canary

The alerts Worker leaves the five-minute canary off by default. In Workers Logs for `nntune-alerts-production`, filter for `music-playback-canary` to see the build, scheduled time, first-byte milliseconds or failed step, and Discord delivery result. It alerts on two adjacent failures or a first-byte p95 above 800 ms across six scheduled slots. A rejected alert is retried at the next tick if its threshold is still breached.

- Issue a dedicated, expiring `ntk_` key on the synthetic service account with `library:read` and `stream:read`. Use a fixed admitted track and a dedicated API Access service token. Put the key, playback UUID and Access credentials in the protected `MUSIC_CANARY_CONFIG` JSON secret as `key`, `track`, `accessId` and `accessSecret`.
- Keep the credential ID and expiry in custody. Revoke the key with a fresh account session via `DELETE /v1/credentials/{credential_id}`. An issued grant may remain usable until expiry. Revoke the canary's Access token separately.
- With the reviewed checkout, staging credentials, staging `MUSIC_CANARY_CONFIG` and `OPS_ALERT_WEBHOOK_URL`, run `python3 .github/scripts/music_canary_deploy.py stage <sha>`. The disposable Worker runs on workers.dev and probes the existing staging playback endpoints. Record 13 consecutive green readings spanning one hour from its Workers Logs. Run `stage-clean <sha>` with the same helper and revoke the staging credential pair.
- After production playback handback and key admission, pass the 5xx delivery proof on the approved commit and set both `PRODUCTION_5XX_ALERT_SHA` and `PRODUCTION_MUSIC_CANARY_SHA` in the protected production environment before dispatching `canary-arm`. Record the first green readings and watch for at least 30 minutes. Use `canary-disarm` to remove the cron and secret without redeploying, then remove the environment secret. Keep the v2 Durable Object migration and export in any rollback build. [Alerts workflow](../.github/workflows/production-worker-5xx-alert.yml)

For rollback, dispatch `disarm`. It detaches the production Workers and verifies that the owned production probe is gone. If the shared production lock cancels the queued run, dispatch it again and verify both outcomes. Keep the token for the health watch, then revoke it and remove release custody. The detached consumer has no public route.

## Integrated error-rate runtime: staging deployment lane, delivery not activated

[`workers/observability/runtime.mjs`](../workers/observability/runtime.mjs)
integrates the staging API Tail projector, durable receive-time error windows,
reducer, renderer and secret-bound Discord delivery. The
[`deploy-alerts-staging` workflow](../.github/workflows/deploy-alerts-staging.yml)
deploys only `nntune-alerts-staging` after a qualifying push to `main`, when the
existing repository deployment token is configured. It derives a temporary
staging config from the [inactive local example](../workers/observability/wrangler.toml.example).
It does not provision a secret or attach the consumer to `nntune-api-staging`.
An already provisioned `OPS_ALERT_WEBHOOK_URL` is allowed only as `secret_text`;
its value is never read by the verifier. **A merged lane is not evidence that the
consumer is deployed, attached or delivering messages.** Check the workflow's
actual deploy and verify results; a credential-gate skip is not a deployment.
Producer deployment settings are unchanged. The [runtime contract and local
verification](../workers/observability/README.md#runtime-contract) describe the
frozen interfaces, retention caps and deterministic local tests. A green local
suite is not Cloudflare/Discord delivery evidence.

Alerting is event-driven: Tail forwards only failed invocations, so healthy
traffic costs no Durable Object request. A complete 60-second DO receipt-time
window alerts when it holds at least 2 failures. Incomplete/overloaded windows are **lost coverage**,
not healthy monitoring: they emit neither a sampled-rate alert nor a pass verdict.
The renderer includes the configured logs link, original receive-time boundaries
and producer release identity (or honest `unknown`), never a consumer build SHA.
Only `GET /health` / `upstream` grouping is currently allowlisted; other grouping
values remain unknown. This is not the separate two-minute sustained-health rule.

Delivery reserves one durable 300000ms global cooldown before any POST, including
failed delivery. This is **at-most-once attempt**, not exactly-once delivery: a
crash after reservation can lose the message; 429/5xx, redirect, network and
5000ms timeout failures have no retry. Response bodies are cancelled without
retaining text. `OPS_ALERT_WEBHOOK_URL` is a secret binding name, not a value to
inspect or paste. A missing/invalid webhook or `LOGS_URL` disables delivery while
cleanup continues. Consumer logs/traces must stay disabled to avoid secret URL
capture in automatic subrequest spans. Public HTTP is always empty 404.

Before deploying, the guard compares the exact bytes of the four runtime modules
against their individual SHA-256 pins in
[`FROZEN_MODULE_SHA256`](../.github/scripts/alerts_staging.py). It reads the
checked-out files directly, so the result is independent of Git history.
Changed bytes, missing or unreadable files, symlinks, or missing or malformed
pins stop the check with `FROZEN_RUNTIME_MISMATCH`. When reviewing an intentional
module update, calculate its new digest with `sha256sum <module-path>` and
review the source and its updated pin in the same PR.

The guard also rejects config drift before deploying.
The generated config disables consumer observability/logs/invocation logs/traces,
workers.dev and preview URLs; it has no routes and only the `v1` SQLite
`ErrorRateAlerts` migration. Verification lists every namespace page, matches the
binding's namespace ID/class/script, and rejects unexpected bindings or enabled
logging. The required `tail-projection` CI job executes the same freeze guard and
offline rejection fixtures. The verifier prints IDs and binding names, not values.
A verification failure happens **after deployment**: it does not automatically
undo a serving version. Do not rerun a failed deployment as a diagnostic shortcut.

Secret provisioning and Tail attachment remain a separate staging-first machine
contract: exact-head CI and review, existing-plan/cost and secret-version checks,
approved attachment, controlled staging breach plus real message/log-link evidence,
health and a tested rollback. This lane supplies only the consumer deployment;
it is not permission to provision secrets, attach Tail, run live delivery or change
production. Missing/invalid configuration keeps delivery fail-closed.

### Staging consumer rollback

This is a recorded procedure, **not an exercised live rollback receipt**. Before
any activation or later redeploy, the authorized executor records the workflow
run/head, current serving deployment/version (from Cloudflare Deployments, not
just the newest uploaded version), last known-good version, namespace ID and
attachment state in the private deployment record. Never record secret values.

1. Pause further staging consumer deployments through the approved workflow
   control, and retain the failed run's evidence. Producer and production data
   remain untouched. If a separately approved Tail attachment is active, its
   authorized executor restores/removes only that attachment under its own
   recorded rollback contract; this lane does not manage producer settings.
2. For an existing known-good version with the same DO migration lineage, use
   pinned Wrangler 4.159.0:
   `wrangler rollback "$LAST_KNOWN_GOOD_VERSION" --name nntune-alerts-staging`.
   Select the recorded version explicitly; never rely on implicit "previous".
   [Cloudflare rollback limits](https://developers.cloudflare.com/workers/versions-and-deployments/rollbacks/)
   prohibit crossing a DO lifecycle migration. No new migration, Worker deletion,
   namespace deletion or durable-history deletion is an undo step here.
   Rolling back past the failure-only runtime is safe mid-window: that build
   keeps its windows under `windows:v2`, which the previous build never reads,
   and mirrors its alert cooldown into the `windows:v1` record that build uses.
   Two bounded staging-only effects remain. The previous build never reads
   or deletes `rows:v2:*`, so up to 2,048 failure rows can sit beside its own
   2,048 until a re-upgraded alarm consumes them. And if the previous build
   consumes the shared alarm while quiet, a closed v2 window is evaluated on
   the first receipt after re-upgrade, so at most one alert per rollback can
   arrive late. Both are accepted: the runtime cannot tell a rollback from
   a running or abandoned alarm, and dropping windows on that guess could
   suppress a real alert. To reduce them, when Tail is attached, detach it
   under its own contract and wait at least 3 minutes (one window plus
   Cloudflare's documented alarm delay) before rolling back. This drain is
   best effort and cannot be verified from outside the object; do not claim
   the 2,048-row cap held through a rollback.
3. On the first deployment there is no pre-creation version to restore. Keep the
   consumer unattached, pause the lane and preserve the Worker/namespace. Fix
   forward through an exact-head reviewed PR; do not invent a rollback ID.
4. Recheck Cloudflare's active deployment against the selected version and run
   `python3 .github/scripts/alerts_staging.py verify` using existing scoped
   credentials. Confirm observability remains off and attachment state matches the
   approved record. Record version/namespace IDs and staging API health; require
   controlled delivery evidence separately before calling monitoring live.

Source undo is a normal gated revert PR. Reverting workflow source does not undo
a Cloudflare deployment. No live deployment, delivery test or rollback drill was
performed while adding this lane. Production stays passive.

## Current baseline and gaps

- **Cloudflare Logs:** use the Cloudflare dashboard under **Workers & Pages → [service] → Observability → Logs** only if Workers Logs are enabled for that deployed service. The `staging-api` lane's generated config sets `[env.staging.observability] enabled = true`; a deploy from before that setting left `nntune-api-staging` with `observability: null`, which persists no records, so confirm the Worker's settings show observability enabled before expecting any record. The logging contract is implemented in code but not yet emitted by any deployed Worker: [`docs/logging-standard.md`](logging-standard.md) specifies the six-key target envelope (`ts`, `level`, `worker`, `trace_id`, `event`, `fields`) with `x-trace-id` propagation, and [`docs/api-errors.md`](api-errors.md) defines the shared `{code, message, retryable}` taxonomy whose `code` is the `error_class` grouping key. `api`/`ingest`/`mb` emit the envelope in code via `crates/nntune-logging`, each record carrying `build_sha` in `fields` (40-hex commit from the public `BUILD_SHA` var, explicit `"unknown"` until a lane wires it; `stream` has only the build-SHA normalizer mirror, no emission yet), but `deploy.yml` carries only the api staging lane (`staging-api`, skipped until the Operator wires staging) so no backend Worker is proven serving; until its first `success` no release/`build_sha` field is deployed, so do not expect `trace_id`/`request_id`, `build_sha`, `release`, `route`/`job`, or `error_class` filters to return results. Cloudflare's native issue grouping is platform-generated; group application errors by the registry `code` in the configured structured-log or tail-consumer/error-tracking view rather than assuming the native grouping key.
- **Cloudflare Issues:** **Workers & Pages → [service] → Observability → Issues** can show grouped Worker failures when enabled. Error-class grouping and release-to-commit linkage are not configured by this repository yet. Use the issue as a starting point, not proof of release attribution.
- **Staging synthetic:** `.github/workflows/e2e-staging.yml` triggers at minute 17 every six hours (`17 */6 * * *`). Each configured scheduled or manually dispatched run executes only the health-only `synthetic` job (monitoring-only); the full staging journey runs solely on the post-deploy call from `deploy.yml` after a successful `staging-web` deploy of the same run. The journey includes signup and other writes and is staging-only. This is not the required five-minute user-flow synthetic. Jobs skip when staging is not configured; check the workflow run and job results before relying on it.
- **Production synthetic:** none is configured. `e2e-staging.yml` exercises the staging URL only; `deploy-production.yml` (web only, disabled unless `PRODUCTION_DEPLOY_ENABLED=true`) runs one post-promotion smoke check, not a scheduled synthetic. Do not attempt production signup, playback setup, or other writes. Any later production synthetic must be explicitly read-only and passive.
- **Alerts:** `deploy-alerts-staging.yml` now defines a staging-only consumer deployment lane with frozen error-rate logic; it neither provisions the Discord destination/secret nor attaches Tail. Check the actual run and environment before calling any monitoring live. No two-minute sustained-red threshold is configured. The expected Discord destination and secret injection still need environment-level verification; do not infer they exist from a secret name mentioned in a task.
- **Rollout/rollback:** `deploy-production.yml` promotes the web Worker through the shared `TogetherWeOwn/.github` gradual-promote action (5% → 50% → 100%, per-stage health gates, automatic rollback); the lane is disabled unless `PRODUCTION_DEPLOY_ENABLED=true`. No error-rate auto-rollback is wired. Of the backend Workers, the api, mb and ingest staging lanes deploy three (the alerts consumer has its own lane) — see the future-lanes section of [`docs/ops.md`](ops.md#staging-promotion-checklist). The current staging checklist in [`docs/ops.md`](ops.md#staging-promotion-checklist) documents the web redeploy rollback; it does not cover Worker rollback or prove which SHA is serving.

## Where to look after the kit is enabled

1. Open the Cloudflare dashboard for the account that owns NNTune v2.
2. Go to **Workers & Pages** and select the affected service/environment: `nntune-web-staging` or `nntune-web`; Worker services, when deployed, are named `nntune-api`, `nntune-ingest`, `nntune-stream`, `nntune-mb`, `nntune-repair`, and `nntune-transcode`; staging Workers use the `-staging` suffix (for example `nntune-stream-staging`, `nntune-repair-staging`, `nntune-transcode-staging`). Name sources: `nntune-web[-staging]` is pinned in `apps/web/wrangler.toml`, and `nntune-stream[-staging]` / `nntune-repair[-staging]` / `nntune-transcode[-staging]` in their active `wrangler.toml` files; `nntune-api[-staging]` is pinned in the config `deploy.yml` generates for `staging-api`; `nntune-ingest[-staging]` is pinned in the real `workers/ingest/wrangler.toml` and the config `deploy.yml` generates for `staging-ingest`, and `nntune-mb-staging` / `nntune-mb-production` in the real `workers/mb/wrangler.toml` and the config generated for `staging-mb`.
3. In **Observability → Logs**, search for a `trace_id` (or legacy `request_id`/job identifier) and inspect `build_sha`, `release`, `route`/`job`, and `error_class` **only after those fields are present in the deployed structured events**. Follow the same trace ID through downstream Worker, Durable Object, and queue/consumer events where propagation has been implemented.
4. In **Observability → Issues**, inspect grouped uncaught Worker failures. Use the linked structured event or configured tail-consumer/error-tracking event to find its release and error class; the native issue view may not carry those fields.
5. In **Notifications**, inspect the configured NNTune alert rule and Discord destination. Test delivery with a controlled staging alert and verify the resulting message in the ops channel. Never copy a webhook value into a ticket, terminal transcript, or repository.

Dashboard labels and service names are navigation hints; exact URLs and availability are account/environment-dependent. If a service, field, alert rule, or destination is absent, record it as missing/unverified rather than assuming it is active.

## From an alert to the responsible change

Once release-tagged alert events are available:

1. Open the alert's log link. Record timestamp, environment, `trace_id` (legacy `stream` events may carry `request_id` instead) or job ID, `error_class`, and full `build_sha`/`release`. Do not copy user data or secret-bearing fields into incident notes.
2. Open the commit for that full SHA in GitHub and inspect its associated pull request. If the alert does not link directly, search the repository's commit/PR history for the exact SHA and compare it with the release reported by the deployed service. Do not infer causality from the newest PR title alone.
3. Follow the `trace_id` across Worker → Durable Object/queue → consumer logs where propagation is implemented. (Legacy `stream` events may still carry `request_id`.) For an uncaught exception, start with the Cloudflare Issue and its stack trace, then confirm the matching release in the structured event or error-tracking view.
4. Record the environment, first/last-seen times, error class, correlation ID, release SHA, related commit/PR URL, impact without PII, and mitigation/rollback decision.

Until the deployed service exposes and verifies its build identity, neither a workflow run nor the public `/api/health` response proves which SHA is serving. See the build-identity caveat in [`docs/ops.md`](ops.md#staging-promotion-checklist).

## Alert response

- **5xx/error-rate spike or red health/readiness:** open the linked logs and establish whether the signal is isolated or sustained. The requested readiness alert threshold is more than two minutes continuously red; until that rule is configured and tested in staging, use this as a response target, not a claim about current paging behavior. Confirm environment and serving SHA before changing anything.
- **Unhandled exception or crash loop:** inspect the Cloudflare Issue and corresponding structured/error-tracking event. Correlate by `error_class` and trace/job ID (legacy `stream` events may carry `request_id`) when those fields are deployed; do not log raw exception messages if they may contain secrets or personal data.
- **Synthetic failure:** inspect the run's environment, flow step, and timestamp. Current scheduled coverage is staging-only: a health smoke every six hours (scheduled/manual runs never run the full journey). The requested five-minute staging flow and a separate passive, read-only production check are not configured; do not claim either is active until each is implemented and verified in its allowed environment.
- **Discord notification missing:** inspect the alert rule and destination configuration after they have been provisioned. Verify secret availability by name only through the authorized configuration path. Never print, fetch, or rotate the webhook value as a diagnostic shortcut.

## Rollback and verification boundaries

Staging is the first verification target. The current web rollback procedure is to rerun all jobs for the last known-good successful staging deployment as documented in [`docs/ops.md`](ops.md#staging-promotion-checklist); confirm `staging-web` succeeds and verify staging health. The rerun also redeploys the api Worker when `staging-api` is configured, but that is not verified api rollback; it does not deploy or roll back the ingest, stream, MB, repair or transcode Workers, and does not prove the serving SHA. Establish and test each Worker rollback separately before relying on it.

Production monitoring is passive. No production deploy, synthetic write, data migration, secret change, or alert-suppression change is authorized by this runbook. Do not manufacture production incidents to test alert delivery.

## Verification checklist for the completed kit

Do not mark an item live without dated evidence for the exact deployed environment and release:

- Workers Logs persist structured JSON events conforming to [`docs/logging-standard.md`](logging-standard.md) (six-key envelope with propagated `trace_id`, namespaced `event`, flat redacted `fields`), carrying `build_sha`/`release` (Git SHA), `route`/`job`, and `error_class` (the [`docs/api-errors.md`](api-errors.md) registry `code`); the dedicated secret/PII redaction test passes.
- A controlled staging error produces a release-linked event and a Discord alert with a useful log link. Confirm the event's SHA points to the responsible commit/PR. Production verification remains passive.
- Staging 5xx/error-rate, uncaught-exception, and health/readiness alerts are exercised; confirm health/readiness fires only after the configured two-minute sustained-red condition.
- The main user-flow synthetic runs every five minutes in staging and alerts on failure. A separately verified production synthetic, if configured, is read-only and passive; none exists in the current repository baseline.
- The shared promotion action's gradual rollout and error-rate rollback are exercised on staging. Record the pre-release and rollback SHAs and verify recovery; do not infer Worker rollback support from the existing web-only procedure.

The current repository baseline does not satisfy this checklist. Use staging evidence for active tests and production configuration/read-only evidence separately.
