# Development

## First checkout

Set up for focused development, push a PR branch for GitHub Actions
verification, then read the runbooks before touching production. Full
suites and CI gates do not run locally.

Prerequisites:

- Rust stable with the `wasm32-unknown-unknown` target (all backends compile
  to `wasm32` for deployment): `rustup target add wasm32-unknown-unknown`.
- Node 24 for `apps/web` (the CI `NODE_VERSION`) and pnpm 10 (the frontend
  pins its lockfile for pnpm); the `e2e` harness uses Node 26, kept in sync
  with `@types/node` in `e2e/package.json` (as in the CI `e2e-lint` job).
- Python 3.11+ (repo lint and CI scripts).
- No secrets are needed for any local test. Secret *names* are listed in the
  [README](../../README.md#secrets-never-committed); values live in GitHub
  Actions secrets or shell exports, never in this repo.

```sh
# Web frontend
pnpm --dir apps/web install --frozen-lockfile
pnpm --dir apps/web dev
# E2E harness (Playwright; chromium needed for browser-level self-tests)
cd e2e && npm ci && npx playwright install chromium && cd ..
```

Rust needs no install step: `cargo` fetches dependencies on first build.
On Linux without system browser dependencies, use
`npx playwright install --with-deps chromium` instead (as CI does).
If `NODE_ENV=production` is exported in your shell, npm silently omits the
dev dependencies the harness needs; install with `npm ci --include=dev`
instead (same caveat as in `e2e/README.md`).

The workspace in the root `Cargo.toml` holds the shared crates, `workers/stream`,
`workers/youtube` and the two containers. `workers/api`, `workers/ingest`,
`workers/mb`, `workers/repair` and `workers/transcode` are standalone crates
with their own lockfiles: build and test them with
`--manifest-path workers/<name>/Cargo.toml`.

## Verification: GitHub Actions first

Push commits to the PR branch and open a draft PR while the work is incomplete.
[`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) runs the Rust
workspace and standalone Worker suites, frontend checks and builds, the
migration gates and the offline E2E harness validation. Its aggregate gate is
the `Check` job. Do not reproduce this workflow as a local full suite.

Locally, reproduce a single failing test or crate from the failing Actions
job. Rust builds go through the bounded Cargo pool:

```sh
python3 scripts/cargo_cache.py run -- test -p <package> <fully_qualified_test_name> -- --exact
```

For a documentation-only change, focused static checks are enough locally,
for example the public-text scan that CI also runs:

```sh
python3 .github/scripts/public_text_lint.py
```

Record the reviewed head SHA and the exact-head Actions run and job links as
CI evidence, not local transcripts.

## Production health check

`python3 scripts/cf_health_check.py [--hours 24] [--json]` reports art 5xx rate, art edge
cache hit rate (the API's Cache API lookups), API wall p50 and p95 (overall and member-facing) and Worker errors from
Cloudflare. It reads `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID` and `NNTUNE_ZONE_ID`
from the environment; the token needs read access to account Analytics, Workers
Observability and zone Analytics. Flags such as `--max-art-5xx 0.01` or `--max-p95-ms 2000`
make the exit code non-zero on a breach; `--help` lists them all. A dataset that cannot be
read prints `unavailable: <reason>`, and counts as a breach when its threshold is set.

## Production

There is no staging deploy. Every merge to `main` runs
[`deploy-production.yml`](../../.github/workflows/deploy-production.yml)
and deploys production directly — migrations, MusicBrainz, Stream, the API
and the web Worker, with no gate and no board approval. A PR labeled
`preview:site` gets a disposable workers.dev site instead, rebuilt on every
push while the label is on; that is where a change runs before merge. See
[Production deploys](../ops.md#production-deploys) for the full job and
[PR previews](../ops.md#pr-previews) for the preview mechanism.
Version tags are covered in [03_release.md](./03_release.md).
