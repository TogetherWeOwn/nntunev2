---
title: Project Conventions
model: gpt-6-1-sol
reasoning: low
input: incremental
tools:
  - browse_code
  - modify_pr
include:
  - "**/*.rs"
  - "apps/web/src/**"
  - "ci/**"
  - ".github/scripts/**"
exclude:
  - "**/tests/**"
  - "**/*.test.ts"
  - "ci/test*"
  - ".github/scripts/test_*.py"
requires:
  - Check
maxBudgetPerRun: 5
maxBudgetPerPR: 25
conclusion: neutral
showToolCalls: true
---

# Project conventions review

- Keep private links, tracker identifiers, account identifiers and handoff paths out of this public repository (`.github/scripts/public_text_lint.py`).
- Follow the clean-room, YouTube embed-only and MetaBrainz licence rules in `docs/guardrails.md` (`.github/scripts/clean_room_lint.py`).
- The web app talks only to `workers/api` through `apps/web/src/lib/api/client.ts`.
- A renamed migration keeps its bytes and records `renamed_from` in `migrations/manifest.toml`.
- Never commit secrets or secret values; secret names only.
