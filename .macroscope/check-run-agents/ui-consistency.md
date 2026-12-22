---
title: UI Consistency
include:
  - "apps/web/src/**"
---

# UI consistency review

Review only the changed lines.

- Colours, type, space, radii and motion come from the `--nt-*` tokens in `apps/web/src/lib/design/tokens.css`; no hard-coded values.
- Icons come from `apps/web/src/lib/design/icons.ts` and member-facing copy from `strings.ts`.
- Graphics keep 3:1 contrast in every palette; focus stays visible.
- Touch targets keep the `--nt-target-coarse` minimum; motion respects reduced motion.
- An error a member sees shows its error reference (`ErrorReference.svelte`).
- No new UI libraries, fonts or third-party scripts.
