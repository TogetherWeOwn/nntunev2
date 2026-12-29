# Library likes verification

Prove that NNTune library likes persist for the signed-in member across reloads and account switches without leaking to another member.

## Evidence boundary

This check proves candidate `apps/web` UI behavior, client session-binding enforcement, auth-fence invalidation, and cross-account isolation against an isolated synthetic per-account API over `http://localhost`. It uses a synthetic `HttpOnly` session cookie (`nntune_synthetic_session`) because browsers reject `__Host-nntune-session` `Secure` cookies on plain `http://localhost` (matching `e2e/helpers/accounts.ts`).

Live backend verification remains separate and belongs to live release trials:

- Production HTTPS `__Host-nntune-session` cookie handling
- Live `workers/api` like and auth handlers
- Live database persistence across real accounts

## Files

| File | Role |
|---|---|
| `journey-map.json` | Synthetic accounts (`member-a`, `member-b`), test tracks (`Coral Horizon`, control `Tidal Echo`), evidence boundary, setup steps, ordered user steps, cleanup rules, uncovered features, undo step, and `lastVerifiedVersion`. |
| `model.ts` | Strict map validator (including step order, actor ownership, and evidence boundary) and pure evaluators (`evaluateJourney`, `evaluateCrossTabSwitch`) with typed failure codes. |
| `model.test.ts` | Offline unit checks for map validation, clean runs, lost likes after reload, cross-account leaks, control-only or missing empty states on `/library/liked`, return persistence, cross-tab return persistence and Member B `DELETE` detection, cleanup restoration, control-track mutation, wrong-account writes, taste-session binding enforcement, pre-login unexpected request recording, and cross-origin URL sanitization. |
| `synthetic-api-core.ts` | Pure per-account synthetic API router enforcing session cookies, `x-nntune-session-binding` on like writes and `GET /v1/me/taste/session`, pre-login and authenticated unexpected request tracking (stripping external URL credentials, queries, and fragments), and fault modes (`drop-like-on-reload`, `drop-like-on-other-sign-in`, `leak-like-to-account`, `leak-control-track-to-account`). |
| `synthetic-api.ts` | Playwright context adapter wiring `synthetic-api-core.ts` to the browser context. |
| `journey.ts` | Browser driver that signs in through `/auth/magic`, toggles hearts on `/library/tracks`, checks `/library/liked`, reloads, switches accounts, checks cross-tab invalidation plus Member A return persistence and write isolation, and restores the initial state. |
| `library-likes.spec.ts` | Playwright spec covering the live journey, cross-tab switch check (including Member B's visible empty state, zero rows, zero extra writes, and Member A's retained like on return), exact visible titles in the matching track row in both tabs, and browser negative replays (`drop-like-on-reload`, `leak-like-to-account`, `leak-control-track-to-account`, unbound taste read plus pre-login probe plus unrecognized API read plus unknown-target write, and cross-tab Member B `DELETE` plus Member A like loss). |
| `playwright.ts` | Resolves `@playwright/test` from `apps/web/package.json` without duplicating dependencies. |
| `playwright-configs.mjs` | Pure config builders for Pilot D (`reuseExistingServer: false`) and baseline (`NNTUNE_VERIFY_BASE_URL` required, `webServer: undefined`). |
| `playwright.config.ts` | Standalone Playwright configuration targeting a freshly built `apps/web` candidate on `http://localhost:4173` or `NNTUNE_VERIFY_BASE_URL`. |
| `baseline.playwright.config.ts` | Baseline Playwright configuration pointing `apps/web/tests/library-account-likes.spec.ts` at the exact `NNTUNE_VERIFY_BASE_URL` owned by `benchmark.mjs`. |
| `benchmark.mjs` | Five-pair AB/BA alternating comparison script with checkout-dir (`.git`) and in-directory `--evidence-dir` kernel locking (`flock`, independent of `TMPDIR`), candidate build SHA verification (including `--skip-build` staleness rejection), owned-preview probe verification, zero-retry enforcement, incomplete-run rejection, and unified candidate preview targeting. |
| `benchmark.test.mjs` | Offline unit checks for `benchmark.mjs` scheduling, Playwright JSON parsing, retry and post-setup error rejection, config port consistency, split-`TMPDIR` checkout and evidence-directory kernel locking (including crash recovery, symlinks, and malformed lock files), `--skip-build` build-revision checks, and owned-preview verification. |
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

3. Run the five-pair AB/BA alternating comparison against the existing library likes spec on a browser runner.

	node verification/library/benchmark.mjs --runs 5 --out /path/outside/repo/comparison.json --evidence-dir /path/outside/repo/evidence

   Relative `--evidence-dir` paths start at the directory where you invoke the benchmark. The comparison fails if setup fails, a post-setup exception happens, fewer than the requested pairs complete, any test fails or retries, any account state is wrong, or the Pilot D median exceeds the baseline median by more than five minutes.

## Maintenance and undo

- Update `lastVerifiedVersion` in `journey-map.json` after verifying a new `apps/web` or `workers/api` revision.
- Undo this trial by removing `verification/library/` from the release reviewer procedure and removing its `release-checks` step in `.github/workflows/ci.yml`. Keep `apps/web/tests/library-account-likes.spec.ts` and the existing account switch tests intact.
