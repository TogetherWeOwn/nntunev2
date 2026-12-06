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
alongside `web-build` and `web-e2e` under the `ci-ok` gate. Full frontend
suites/build verification belong there, not in a local CI mirror.

Local tests are only for focused reproduction of one failing Actions test;
select that test, not the entire frontend or Playwright suite. Heavy focused
reproduction/builds use the guarded `boat` PATH wrapper with `--no-env`,
source-only export and verified cleanup, never a heavy raw-host fallback.
See [verification policy](../../CONTRIBUTING.md#verification-github-actions-first)
for limits and exact-head Actions run/job evidence. Playwright's browser
and system-library requirements remain in `playwright.config.ts`.

## Bundle budget

CI fails `web-build` when total client JS exceeds **641,000 B**.
The checker reports the file count and raw bytes of every `*.js` file under
`.svelte-kit/output/client` after `pnpm build`. The budget is pinned in
[`check_web_bundle_budget.py`](../../.github/scripts/check_web_bundle_budget.py)
(`BUDGET_CLIENT_JS_BYTES`). It was advisory at 600,000 B until the
CEIL-BUNDLE-SPLIT-3 change. Baseline was 628,031 B across 96 files before it,
leaving about 2% of headroom. The total counts lazy chunks no cold load fetches,
so it only guards growth.

Cold-load JS is gated per route by
[`check_web_initial_js.py`](../../.github/scripts/check_web_initial_js.py):
every page route must fit **150,000 B raw and 60,000 B gzip** (40,000 B gzip
route-specific). Routes that do not yet fit have an explicit ceiling in
`ROUTE_CEILINGS`, equal to their measured size plus about 1%; ceilings only
ratchet down and the check fails when a route that fits still has one.

Production builds run a build-only Terser compression pass in Vite's
`renderChunk` hook, alongside the default Oxc minification. This happens before
chunk content hashes are finalized and supplies a source map for composition.
It uses safe ES2020 compression, without property mangling or unsafe transforms;
application features and the raw-byte report remain unchanged. Verify the result
in the exact-head Actions `web-build` job, which runs the build and
`python3 .github/scripts/check_web_bundle_budget.py`; cite its job URL and total.

Update the budget in its own PR. Use that Actions build to verify the total,
account for expected dependency or route growth, and record the measurement
here and in the splitting plan alongside the new `BUDGET_CLIENT_JS_BYTES`.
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
in a `web-e2e` shard with the rest of the Playwright suite. Use that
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
