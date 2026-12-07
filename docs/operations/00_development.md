# Development

## First checkout

Set up for focused development, push a PR branch for GitHub Actions
verification, then read the runbooks before touching staging. Full suites
and CI gates do not run locally.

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

## Staging and production

Pushing to `main` runs [`deploy.yml`](../../.github/workflows/deploy.yml):
`staging-web` deploys `apps/web`, the `staging-api`, `staging-mb`,
`staging-ingest` (and opt-in `staging-stream`) lanes deploy the Workers, and
`post-deploy-e2e` runs the full Playwright journey after the web and API
deploys succeed. Pull requests get no preview deploy. A green `staging-api`
job can be an unconfigured skip, so lane success alone is not API acceptance;
see the [per-Worker evidence contract](../ops.md#future-worker-deploy-lanes-required-rollback-evidence).

Production deploys, migrations, secret or grant changes and flag changes are
separate release tasks run through the protected `deploy-production` and
`production-*` workflows, after the same build ran on staging. The
[staging promotion checklist](../ops.md#staging-promotion-checklist) and
[post-cutover releases](../ops.md#post-cutover-releases) give the order.
Version tags are covered in [03_release.md](./03_release.md).
