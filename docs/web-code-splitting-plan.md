# Web per-route code splitting plan

Plan for keeping the web client inside its bundle budget as route-level
features land. This document changes no code; it records the measured
starting point, the splitting rules a new route or heavy feature must
follow, and the order to apply them in.

## The constraint

CI warns when total client JS exceeds 600,000 raw bytes
(`.github/scripts/check_web_bundle_budget.py`, run by the `web-build`
job). The 2026-12-04 route-split build measured 581,418 B, leaving 18,582 B
of headroom during the web redesign. CI fails if the build output is missing
or the checker cannot record a nonempty measurement. [Baseline build](https://github.com/TogetherWeOwn/nntunev2/actions/runs/47372570047/job/145184904089)
The gate sums all emitted client JS, so moving code into a lazy chunk
alone does not reduce that total. Lazy loading still reduces the bytes
loaded before the corresponding interaction or route is needed.

## Where the bytes are today

Largest client files from the historical 314,730 B baseline (raw bytes):

| File | Bytes | What it is |
| --- | ---: | --- |
| `nodes/9.*.js` | 61,957 | `/library` page |
| `nodes/8.*.js` | 52,459 | `/demo/player` page |
| `chunks/CN88kLYU.js` | 42,171 | Svelte runtime (shared, unavoidable) |
| `chunks/BBY8yOdC.js` | 41,850 | Code shared between the player surfaces |
| `nodes/12.*.js` | 18,699 | `/onboarding/byop` page |
| `nodes/4.*.js` | 9,601 | `/account/billing` page |
| `nodes/5.*.js` | 8,497 | `/account/provider` page |
| everything else | ≤ 7,118 each | Root layout, remaining pages, small chunks |

SvelteKit already emits one chunk per route node, so per-route splitting
at the page level needs no bundler configuration: the risk is not page
chunks, it is heavy code pulled into shared chunks or into the root
layout (`apps/web/src/routes/+layout.svelte`), which every route loads.
The billing page loads its billing client with dynamic imports, the root
layout loads the app player from its universal load (`src/routes/+layout.ts`)
for Library and Now Playing. A mounted player stays mounted across member
routes so playback and the queue survive navigation. The plan-limit dialog
loads when a limit response mounts its wrapper. SvelteKit and Vite still
own vendor and shared chunk placement.

## Rules for new or growing code

1. **Route-local beats shared.** Code used by one route lives under that
   route's directory (or a `$lib` module imported only by it) until a
   second route needs it. Never import route-specific code from the root
   layout, `apps/web/src/app.css`, or a shell component.
2. **Lazy-load interaction-gated features.** Anything only needed after a
   user action (wizards, dialogs, parsers, export/share helpers) loads
   with a dynamic `import()` at the point of use, following the billing
   client precedent. Prefer this over growing the route's eager chunk.
3. **Watch the shared-chunk cliff.** A module imported by two routes
   moves into a shared chunk that both routes pay for; a module imported
   by the layout is paid by all routes. Before adding an import to a
   shared module, check whether the import is the heavy part and keep it
   behind a dynamic import instead.
4. **No manualChunks yet.** Hand-tuned chunk groups add cache-invalidation
   and preload side effects. Revisit only if a shared chunk exceeds the
   Svelte runtime chunk (~42 KB) and rules 1–3 cannot shrink it; any
   change needs a before/after measurement in the pull request.
5. **Measure in the pull request.** Push the PR branch (draft while
   incomplete) and use the exact-head Actions `web-build` job, which runs
   the build and `check_web_bundle_budget.py`. Link the job and record the
   new total and headroom; do not mirror the build gate locally. Follow
   [verification policy](../CONTRIBUTING.md#verification-github-actions-first).
   A change that halves the remaining headroom needs a splitting note like
   this one.

## Initial JS per route (CEIL-BUNDLE, 2026-12-04)

The cold-load targets are 150,000 B raw and 60,000 B gzip per route, with
40,000 B gzip for route-specific code.
`apps/web/tests/web-vitals.spec.ts` measures LCP, INP, CLS and the JS fetched
on the preview build, advisory on a miss and failing on a missing measurement.
After the split, the cold browser runs measured the following JS, gzipped
through startup network idle. [Route measurements](https://github.com/TogetherWeOwn/nntunev2/actions/runs/47372570047/job/145189147818)

| Route | Gzip bytes |
| --- | ---: |
| `/` | 61,921 |
| `/pricing` | 65,886 |
| `/login` | 72,384 |
| `/home` | 77,479 |
| `/library` | 140,055 |

The previous run recorded 105,792 B gzip on `/home`, measuring through
visible route readiness. Use the network-idle window consistently for
future comparisons and repeat the cold-route readback after the next
protected production release. The earlier ~205 kB estimate covered all
emitted JS chunks. [Previous route measurements](https://github.com/TogetherWeOwn/nntunev2/actions/runs/47366097067/job/145162343175)

### Staging cold load at `af26bbb8c` (CX-CWV, 2026-12-05)

The staging cold-load step in `tests/cwv-staging.spec.ts` measured the build
after #2832, verified before and after collection. Targets: page gzip
100,000 B, LCP 1,000 ms, INP 100 ms, CLS 0.02. [Staging run](https://github.com/TogetherWeOwn/nntunev2/actions/runs/47556749324/job/145793414162)

| Route | Page gzip B | JS gzip B | LCP ms | INP ms | CLS |
| --- | ---: | ---: | ---: | ---: | ---: |
| `/` | 119,897 | 75,402 | 360 | 24 | 0.002 |
| `/login` | 121,986 | 77,746 | 364 | 24 | 0.0004 |
| `/signup` | 123,152 | 79,066 | 292 | 8 | 0.0006 |
| `/pricing` | 124,027 | 78,858 | 260 | 16 | 0.016 |
| `/demo/player` | 414,022 | 97,897 | 340 | 16 | 0.002 |
| `/home` | 135,935 | 91,619 | 500 | 16 | 0.0001 |
| `/library` | 194,971 | 145,890 | 808 | 16 | 0.0004 |
| `/now-playing` | 150,428 | 116,241 | 436 | 0 | 0.0003 |

LCP, INP and CLS meet their targets on all eight routes. Only page weight is
over target on every route, by 20 kB (`/`) to 315 kB (`/demo/player`, which
includes its audio preload). The step now also prints gzip bytes by resource
type per route, so the next run shows what the non-script weight is.

Follow-up after the shell, public-page, and member-screen redesigns land:

- Extract context access from the player wrapper. Defer its presentation on
  `/library` and `/now-playing` until a track is selected, while preserving
  the native audio attachment on the first Play gesture and across navigation.
- Move closed Library panels out of the eager route chunk. Split the shell
  further where the same code is being loaded on both member and public
  routes.
- Defer the API client on `/pricing`, `/login`, `/signup`, and `/auth/magic`
  until the route needs to make a request. Preserve passkey user activation.
- CLS on `/home` (about 0.21) and `/library` (0.09 to 0.12), `ssr = false`
  pages: reserve content space before data arrives.

## Order of work when headroom runs low

1. Move the `/library` and `/demo/player` surfaces' interaction-only
   panels (queue management extras, recently-played actions) behind
   dynamic imports; they are the two largest route chunks (114 KB
   combined).
2. Split the BYOP onboarding wizard steps so only the active step is
   eager (18.7 KB today).
3. Audit the shared player chunk: keep playback-critical code eager,
   lazy-load display-only helpers.
4. Only then consider raising the budget, with the measurement history in
   `apps/web/README.md` updated in the same change.

## Related gates

- Accessibility: `apps/web/tests/accessibility-axe.spec.ts` (axe, zero
  serious/critical per route) runs in the `web-a11y` CI job and inside
  the full `web-e2e` suite. Splitting must not hide content from that
  scan; lazy chunks still render before the scan's readiness checks.
- Visual screenshot baselines are deferred until the next shell rebuild;
  when they land, add them per route so a split does not silently change
  first paint.
