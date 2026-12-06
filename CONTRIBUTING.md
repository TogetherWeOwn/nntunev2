# Contributing to NNTune v2

## Commits and PRs

Use [Conventional Commits](https://www.conventionalcommits.org/) for the PR
title (it becomes the squash-commit header): `type(scope): summary`.
Squash-merge only; the branch is deleted on merge.

Keep private links, tracker identifiers and handoff paths out of public work.
The `public-text` CI job (`.github/scripts/public_text_lint.py`) checks file
contents for this.

The PR body follows [the PR template](.github/pull_request_template.md):
what, why, how tested.

## Verification: GitHub Actions first

The full test suites run on GitHub Actions
([`.github/workflows/ci.yml`](.github/workflows/ci.yml)); `ci-ok` aggregates
the required jobs. Push to a branch and open a PR (a draft PR runs only the
planner and static guards; mark it ready to run the full suite).

First-attempt `main` push runs share one CI slot: one runs at a time, and a
newer push replaces a waiting one, whose run then shows as cancelled. Each
run compares its per-push gates and PR evidence with the last `main` commit
whose CI passed, so a replaced commit's changes are still checked. A
production gate that needs green CI on a replaced commit gets it by
re-running that commit's cancelled `ci` run; re-runs keep their own slot.
`deploy-production-mail` accepts only a green first-attempt run. Set the
repository variable `CI_MAIN_PUSH_SHARING=off` to give every push its own
run again.

### Focused reproduction only

Locally, reproduce a single failing test or crate from the failing Actions
job. Rust builds go through the bounded pool:

```sh
python3 scripts/cargo_cache.py run -- test -p <package> <fully_qualified_test_name> -- --exact
```

`scripts/setup` installs the optional pre-push hook (secret scan, migration
checks, and lint/test of the changed Rust and web code).

### Changed-lines mutation gate

`changed-lines-mutation` checks new single-line boundaries in
`scripts/account_export.py` and `scripts/genre_root_coverage.py` against the
tested PR merge's first parent.

## Licences and clean room

Clean-room (no copying from competitor products), YouTube (official embed
only) and MetaBrainz licence rules are in
[AGENTS.md](AGENTS.md#clean-room-youtube-and-metabrainz-guardrails) and are
checked in part by `.github/scripts/clean_room_lint.py`. Fixture audio must be
CC0 (`docs/fixture-audio-licences.md`).

## Merge policy

- Required checks on `main`: `ci-ok`, `gitleaks`, `migrations-staging`,
  `changed-lines-mutation`.
- `main` currently deploys staging. Check for automatic deployment paths
  before merging, including for docs-only changes. A change that could deploy
  to production follows [Production releases](#production-releases).
- For [staging migrations](docs/ops.md#staging-migrations), applies are
  recorded in `schema_migrations` and the staging deploy gate compares them
  with `migrations/manifest.toml`. A PR that renames a migration must keep its
  bytes identical and carry its `renamed_from` manifest history
  (`migrations-staging` enforces it).
- Never commit secrets. `gitleaks` (`.github/workflows/gitleaks.yml`) and
  GitHub push protection enforce this.

## Production releases

A production deploy, migration, secret or grant change, or configuration or
flag change is a separate release task, run through the existing protected
workflow (for example `deploy-production`) with its exact-SHA admission and
environment protection. Verify the same build ran first on staging (see the
[staging promotion checklist](docs/ops.md#staging-promotion-checklist)),
know the rollback target, and take a backup or snapshot before any production
data or schema change. Roll back on a regression.
