# NNTune web app

SvelteKit frontend for NNTune v2, deployed serverless on Cloudflare Workers via
`@sveltejs/adapter-cloudflare`. The app talks **only** to `workers/api` through
the typed client in `src/lib/api/client.ts` — never directly to NNTP providers,
Hyperdrive, R2 or KV.

Scaffolded with `npx sv create apps/web --template minimal --types ts --no-add-ons`.

## Developing

```sh
pnpm --dir apps/web install
pnpm --dir apps/web dev
```

## Checks

Push the PR branch and open a draft PR while incomplete. GitHub Actions
[CI](../../.github/workflows/ci.yml) runs Vitest and Svelte Check in `web-checks`
alongside `web-build`, `web-e2e` and `web-a11y` under the `ci-ok` gate. Full frontend
suites/build verification belong there, not in a local CI mirror.

Local tests are only for focused reproduction of one failing Actions test;
select that test, not the entire frontend or Playwright suite. Heavy focused
reproduction/builds use the guarded `boat` PATH wrapper with `--no-env`,
source-only export and verified cleanup, never a heavy raw-host fallback.
See [verification policy](../../CONTRIBUTING.md#verification-github-actions-first)
for limits and exact-head Actions run/job evidence. Playwright's browser
and system-library requirements remain in `playwright.config.ts`.

## Bundle budget

CI warns in `web-build` (advisory, not a failure; owner 2026-11-16: build
first, optimise later) when total client JS exceeds **368,640 B (360 KiB)**,
measured as raw bytes over every `*.js` file under
`.svelte-kit/output/client` after `pnpm build`. The budget is pinned in
[`check_web_bundle_budget.py`](../../.github/scripts/check_web_bundle_budget.py)
(`BUDGET_CLIENT_JS_BYTES`), which also documents the value and this update
procedure — that script is the single source of truth. Baseline was 339,150 B
(~331 KiB, 52 files) on 2026-11-03 for the W10 app shell (shell routes and
furniture plus review-fix logic, PR #907), leaving ~8% headroom for the next
first-party features while catching heavy additions (a charting or date
library typically adds 50+ KiB).

Production builds run a build-only Terser compression pass in Vite's
`renderChunk` hook, alongside the default Oxc minification. This happens before
chunk content hashes are finalized and supplies a source map for composition.
It uses safe ES2020 compression, without property mangling or unsafe transforms;
application features and the raw-byte report remain unchanged. Verify the result
in the exact-head Actions `web-build` job, which runs the build and
`python3 .github/scripts/check_web_bundle_budget.py`; cite its job URL and total.

To update the budget deliberately, in its own PR: use that Actions build,
confirm the growth is expected from the dependency/route change, bump `BUDGET_CLIENT_JS_BYTES`
with a comment citing the reason, and update the number in this paragraph.
Never bump it just to hide a warning. A missing or empty build output, a 0 B
total or a result with no files still fails the job. Wasm/script size gates are out
of scope here (tracked separately as Wasm enforcement). Before adding code
that spends a visible share of the remaining headroom, follow the per-route
splitting rules in [`docs/web-code-splitting-plan.md`](../../docs/web-code-splitting-plan.md).

The total counts lazy chunks too. The `web-e2e` spec
`tests/web-vitals.spec.ts` measures LCP, INP and CLS and the JS fetched on the
preview build for representative routes and writes them to the job summary.

## Accessibility gate

`tests/accessibility-axe.spec.ts` runs axe (`@axe-core/playwright`) over
every route and fails on any serious or critical violation. It runs in CI
as the `web-a11y` job and as part of the full Playwright suite. Use that
Actions job for the gate, not a local full-route scan. Minor/moderate
findings are attached to the test report as warnings, not failures.

## Deploy

The tracked Wrangler config is [`wrangler.toml`](wrangler.toml) in this
directory (staging/production names, no backend bindings or secret values).
[`.github/workflows/deploy.yml`](../../.github/workflows/deploy.yml) runs
`staging-web` on pushes to `main` (no per-PR preview deploys). Its
`gate` job checks for `CLOUDFLARE_API_TOKEN`; deploys also require the
`CLOUDFLARE_ACCOUNT_ID` secret (names only; the full account ID stays private).
`post-deploy-e2e` follows a successful `staging-web`, not `staging-api`.

The same push runs the staging-only API Worker lane, `staging-api`, behind
that token gate. API deploy steps skip unless all public Actions variables
`HYPERDRIVE_ID_STAGING`, `API_RP_ID_STAGING` and `API_RP_ORIGIN_STAGING` are
present. A configured deploy requires the fail-closed
`workers/api/check_hyperdrive_cache.sh` gate (no `--allow-skip`), a canonical
HTTPS origin matching the RP ID, and Hyperdrive staging-inventory parity.
The generated API config sets `HYPERDRIVE_CACHING_DISABLED=1` only after the
cache gate passes, and the deploy passes public `BUILD_SHA`.

Lane existence or overall workflow success — even a successful `staging-api`
job whose deploy steps skipped — is not a non-skipped API deploy or proof of
exact-build health, activation or rollback. Follow the
[per-Worker evidence contract](../../docs/ops.md#future-worker-deploy-lanes-required-rollback-evidence)
alongside the [web staging checklist](../../docs/ops.md#staging-promotion-checklist).
Operator-owned staging configuration and Worker-secret wiring, authorized
Access credential injection, and backend binding activation, migrations,
health and rollback acceptance remain outstanding. The other backend Workers
(`ingest`, `stream`, `mb`, `repair`) still have no deploy lanes; production
promotion remains separate and gated. See the [operations runbook](../../docs/ops.md).
Locally, `pnpm --dir apps/web preview` serves the production build.

Never commit secrets. `HYPERDRIVE_ID_STAGING`, `HYPERDRIVE_ID_PROD` and
`HYPERDRIVE_ID_MB` are non-credential GitHub Actions **variables**, not
secrets or database URLs, and this frontend does not use them; actual
credentials live in GitHub Actions secrets and Cloudflare only.

## Structure

```text
src/lib/api/      # typed API-worker client (OpenAPI codegen replaces the types, not the call sites)
src/lib/billing/  # plan matrix, usage evaluation, checkout/portal client — display only, enforcement is server-side
src/lib/design/   # design tokens; app-wide styles in src/app.css
src/lib/format.ts # display formatting (durations, byte counts)
src/routes/       # landing (/), health (/api/health), pricing (/pricing), billing (/account/billing), …one route per slice
tests/            # Playwright smoke
```
