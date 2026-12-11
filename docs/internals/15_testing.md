# Testing

## Where tests live

Tests sit next to the code they cover; for a full-browser `e2e/` journey, point `E2E_BASE_URL` at a `preview:site` PR preview (there is no staging deploy).

## What to test

Keep a test when it pins behavior a user, operator or the release gates depend on: money and usage accounting, grants and auth, migrations, deploy admission, and documented contracts such as `docs/api-errors.md`. Do not add a test that only restates the implementation.
