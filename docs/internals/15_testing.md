# Testing

## Where tests live

- Rust unit and integration tests sit next to each crate and Worker (`cargo test`); the standalone Workers use `--manifest-path workers/<name>/Cargo.toml`.
- The web app uses Vitest and Svelte Check (`pnpm --dir apps/web test`, `pnpm --dir apps/web check`).
- The Playwright harness in `e2e/` has offline self-tests (`npm run test:unit`), which still run in CI. There is no staging deploy; point `E2E_BASE_URL` at a `preview:site` PR preview for a full-browser journey.
- Deploy, admission and release tooling in `ci/` and `.github/scripts/` has Python and Node tests that CI runs.

## What to test

Keep a test when it pins behavior a user, operator or the release gates depend on: money and usage accounting, grants and auth, migrations, deploy admission, and documented contracts such as `docs/api-errors.md`. Do not add a test that only restates the implementation.

## Running

GitHub Actions runs the full suites. Locally, reproduce one failing test or crate from the failing job; Rust builds go through `python3 scripts/cargo_cache.py run -- test -p <package> <test> -- --exact`.

## Locked builds in Actions

In Actions, the `cargo-deny` job's `Prove committed lockfiles are fresh`
step checks the workspace and api/mb/ingest/repair lockfiles.
Those four Worker jobs also pass --locked to every test/clippy/check
invocation, including wasm32 checks and clippy, so CI cannot silently
re-resolve their dependency graphs. Formatting checks are unchanged.
The workspace rust-test job separately pins one --locked probe:
nntune-core --no-default-features. This is not a claim that every workspace
command uses `--locked`; the standalone transcode Worker is outside the
four-Worker freshness/compiling-flag gate.

The four Worker test commands below document existing **Actions coverage**,
not a local checklist:

```text
cargo test --locked --manifest-path workers/api/Cargo.toml --all-targets
cargo test --locked --manifest-path workers/mb/Cargo.toml --all-targets
cargo test --locked --manifest-path workers/ingest/Cargo.toml --all-targets
cargo test --locked --manifest-path workers/repair/Cargo.toml --all-targets
```

The API job additionally selects its ignored acceptance cases and skips
Postgres cases handled by the separate database job. The transcode Worker
job runs its own tests without `--locked`. `e2e/tests/workflows.spec.ts`
pins this section against `ci.yml`.

## Evidence

Record the reviewed head SHA and exact-head **Actions run/job links** with
conclusions as CI evidence, not local transcripts. Reviewers and the
task owner use those links without waiving required checks; a merge to
`main` deploys production directly, so a green `Check` run is the last
gate before a change ships.
