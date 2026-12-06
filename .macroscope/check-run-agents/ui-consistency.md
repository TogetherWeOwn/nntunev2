---
title: UI Consistency
include:
  - "apps/web/src/**"
---

# UI consistency review

Review only the changed lines.

- Colours, type, space, radii and motion come from the `--nt-*` tokens in `apps/web/src/lib/design/tokens.css`; no hard-coded values.
- Icons come from `apps/web/src/lib/design/icons.ts` and member-facing copy from `strings.ts`.
- Text keeps 4.5:1 contrast and graphics and focus 3:1 in every palette; focus stays visible.
- Touch targets keep the `--nt-target-coarse` minimum; motion respects reduced motion.
- An error a member sees shows its error reference (`ErrorReference.svelte`).
- No new UI libraries, fonts or third-party scripts.
