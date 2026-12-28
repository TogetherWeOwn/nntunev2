# Library likes verification

Prove that NNTune library likes persist for the signed-in member across reloads and account switches without leaking to another member.

## Files

| File | Role |
|---|---|
| `journey-map.json` | Synthetic accounts (`member-a`, `member-b`), test tracks (`Coral Horizon`, control `Tidal Echo`), setup steps, ordered user steps, cleanup rules, uncovered features, undo step, and `lastVerifiedVersion`. |
| `model.ts` | Map validator and pure journey evaluator (`evaluateJourney`) with typed failure codes. |
| `model.test.ts` | Offline unit checks for map validation, clean runs, lost likes after reload, cross-account leaks, return persistence, cleanup restoration, control-track mutation, and wrong-account writes. |
| `synthetic-api.ts` | Per-account synthetic API router enforcing session cookies and `x-nntune-session-binding`, plus fault modes (`drop-like-on-reload`, `leak-like-to-account`) for negative browser replays. |
| `journey.ts` | Browser driver that signs in through `/auth/magic`, toggles hearts on `/library/tracks`, checks `/library/liked`, reloads, switches accounts, checks cross-tab invalidation, and restores the initial state. |
| `library-likes.spec.ts` | Playwright spec covering the live journey, cross-tab switch check, and both negative browser replays against the candidate web build. |
| `playwright.ts` | Resolves `@playwright/test` from `apps/web/package.json` without duplicating dependencies. |
| `playwright.config.ts` | Standalone Playwright configuration targeting the `apps/web` candidate build on `http://localhost:4173` or `NNTUNE_VERIFY_BASE_URL`. |
| `benchmark.mjs` | Five-alternating-run comparison script pairing `apps/web/tests/library-account-likes.spec.ts` against `verification/library/library-likes.spec.ts` on the same preview server. |
| `benchmark.test.mjs` | Offline unit checks for `benchmark.mjs` statistics, Playwright JSON parsing, and budget checks. |
| `package.json` | Marks `verification/library/` as private ESM with zero dependencies so Node and Playwright load TypeScript and ESM modules directly. |

## Reused tests

This trial reuses patterns and helpers from these existing files and leaves every one of them unchanged.

- `apps/web/tests/library-account-likes.spec.ts`
- `apps/web/tests/account-switch-library-playback.spec.ts`
- `apps/web/tests/account-security-library-cache.spec.ts`
- `apps/web/tests/private-library-like-write-isolation.spec.ts`
- `e2e/helpers/private-music-journey.ts`

## Run the checks

Keep private evidence files outside this public repository.

1. Run the offline unit checks.

	node --test verification/library/model.test.ts verification/library/benchmark.test.mjs

2. Run the isolated browser check and negative replays on a GitHub runner or a Boat sandbox, never on the main host.

	pnpm --dir apps/web exec playwright test --config ../../verification/library/playwright.config.ts

   Set `NNTUNE_VERIFY_EVIDENCE_OUT` to a path outside this repository to save structured JSON evidence for the run.

3. Run the five-alternating-run comparison against the existing library likes spec on a browser runner.

	node verification/library/benchmark.mjs --runs 5 --out /path/outside/repo/comparison.json --evidence-dir /path/outside/repo/evidence

   The comparison fails if setup fails, any test fails, any account state is wrong, or the Pilot D median exceeds the baseline median by more than five minutes.

## Maintenance and undo

- Update `lastVerifiedVersion` in `journey-map.json` after verifying a new `apps/web` or `workers/api` revision.
- Undo this trial by removing `verification/library/` from the release reviewer procedure. Keep `apps/web/tests/library-account-likes.spec.ts` and the existing account switch tests intact.
