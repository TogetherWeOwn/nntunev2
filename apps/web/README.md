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
See AGENTS.md "Verifying" for limits and exact-head Actions run/job
evidence. Playwright's browser
and system-library requirements remain in `playwright.config.ts`.

## Bundle budget

CI warns in `web-build` when total client JS exceeds **600,000 B**.
The checker reports the file count and raw bytes of every `*.js` file under
`.svelte-kit/output/client` after `pnpm build`. The budget is pinned in
[`check_web_bundle_budget.py`](../../.github/scripts/check_web_bundle_budget.py)
(`BUDGET_CLIENT_JS_BYTES`). Baseline was 581,418 B after the route split on
2026-12-04, leaving 18,582 B (~3.2%) of headroom during the web redesign. [Baseline build](https://github.com/TogetherWeOwn/nntunev2/actions/runs/47372570047/job/145184904089)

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

The total counts lazy chunks too.

## Accessibility gate

`tests/accessibility-axe.spec.ts` runs axe (`@axe-core/playwright`) over
every route and fails on any serious or critical violation. It runs in CI
in a `web-e2e` shard with the rest of the Playwright suite. Use that
Actions job for the gate, not a local full-route scan. Minor/moderate
findings are attached to the test report as warnings, not failures.

## Deploy

The tracked Wrangler config is [`wrangler.toml`](wrangler.toml) in this
directory. Every merge to `main` deploys production directly: there is no
staging deploy and no gate. `.github/workflows/deploy-production.yml`
builds the web app, applies the web Worker's query-string redaction, then
uploads and deploys the Worker version at 100% (versions upload/deploy, so
routes stay untouched) before smoke-checking that `https://nntune.com`
serves the deployed commit. See [Production deploys](../../docs/ops.md#production-deploys)
for the full job and the standing `production` Environment values it reads.

A same-repository PR labeled `preview:site` instead gets a disposable
workers.dev site (`.github/workflows/deploy-test-site.yml`), rebuilt on every
push while the label is on; this is where a web change runs before merge.
The other backend Workers (`ingest`, `repair`, `transcode`) still have no
deploy lane in `deploy-production.yml`.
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
