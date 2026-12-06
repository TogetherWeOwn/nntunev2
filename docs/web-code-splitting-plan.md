# Web per-route code splitting plan

Plan for keeping the web client inside its bundle budget as route-level
features land. This document changes no code; it records the measured
starting point, the splitting rules a new route or heavy feature must
follow, and the order to apply them in.

## The constraint

CI fails when total client JS exceeds 641,000 raw bytes
(`.github/scripts/check_web_bundle_budget.py`, run by the `web-build`
job). The main build measured 628,031 B, leaving 12,969 B
of headroom; the budget was advisory at 600,000 B before it. CI also fails if
the build output is missing or the checker cannot record a nonempty
measurement. Cold-load size is gated per route by
`.github/scripts/check_web_initial_js.py` (see the section below).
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

## Initial JS per route (CEIL-BUNDLE-SPLIT-3, 2026-12-06)

`check_web_initial_js.py` sums each route's static-import closure from the
built output: client entry, root layout and error nodes, the route's nodes,
render-blocking scripts and the player, which `+layout.ts` loads only for
`/library` and `/now-playing`. Every route must fit 150,000 B raw and 60,000 B
gzip (40,000 B gzip route-specific) unless `ROUTE_CEILINGS` pins a higher
ceiling. Ceilings are the measured size plus about 1% and only ratchet down.
(The checker used to add the player to every member route, which overstated
them by about 75 kB raw / 25 kB gzip.)

| Route | raw / gzip B (main) |
| --- | ---: |
| `/` | 163,589 / 64,590 |
| `/login` | 169,794 / 66,929 |
| `/signup` | 173,395 / 68,250 |
| `/settings` | 171,548 / 67,592 |
| `/pricing` | 171,541 / 68,047 |
| `/auth/magic` | 191,139 / 73,434 |
| `/home` | 209,364 / 81,536 |
| `/library` | 349,814 / 132,581 |

Every ceiling is the main size plus about 1%. Route splitting in #2888 brings
`/`, `/login`, `/signup` and `/settings` under the targets, which then requires
dropping their ceilings in the same change.

Routes that fetch member data when they load carry the Svelte and SvelteKit
runtime (about 97 kB raw), the API client (about 25 kB), the library cache and
the member chrome in the root layout, which puts them near 190 kB raw; `/library`
adds the 77 kB page and the 50 kB player. Lowering their ceilings needs the member
chrome moved out of the root layout, the API client split by endpoint and the
Library page split by panel.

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
  serious/critical per route) runs in the full `web-e2e` suite. Splitting must not hide content from that
  scan; lazy chunks still render before the scan's readiness checks.
- Visual screenshot baselines are deferred until the next shell rebuild;
  when they land, add them per route so a split does not silently change
  first paint.
