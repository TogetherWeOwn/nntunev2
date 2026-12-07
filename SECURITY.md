# Security

Report vulnerabilities through GitHub's
[private vulnerability reporting](https://github.com/TogetherWeOwn/nntunev2/security/advisories/new). The
[security policy](.github/SECURITY.md) covers disclosure and safe harbor.

The rest of this file is for agents and maintainers auditing NNTune v2 or triaging
reports. It defines who is trusted with what, which boundaries a real finding
crosses, and what is intended. The reasoning behind each boundary lives in
[architecture](docs/internals/01_architecture.md), the [threat model](docs/security/threat-model.md),
in their area.

## The model in one paragraph

NNTune v2 serves one admin-curated catalogue: users bring no provider
accounts, indexer keys or NZBs, so the service owns every backend credential.
The trust boundaries are the service credential vault (envelope encryption
under a KEK), accounts and sessions (passkeys and email magic links), signed
stream grants, backend pool budgeting and isolation, the admin-ingest fetch
guards (SSRF, indexer and NZB), and public-repo hygiene (no secrets, private
links or account identifiers in this public repository). The full STRIDE
analysis is the [threat model](docs/security/threat-model.md); KEK and session
secret rotation are in [docs/security](docs/security/).


## How to audit and triage

- Name the precondition first: an anonymous visitor, someone holding an invite, a signed-in
  member (web or Subsonic client), a holder of a signed stream grant, an admin, or the
  operator (the Cloudflare account and GitHub environment secrets).
- Read tests and comments beside the code before calling a behaviour a defect.
  They show author intent and are evidence, not a decision: a test can pin a
  behaviour nobody chose, and a comment can be stale. Only this file and the
  docs say what is intended. If only a test or comment supports a behaviour,
  report it and say so.
- Follow the claim to its effect. A guard in a caller, a schema, or a version
  check elsewhere often means the cited lines cannot do what the report says.
- Rate severity by what the attacker gains.
- Score severity with CVSS v3.1 and report it with GitHub's advisory levels: critical (9.0–10.0),
  high (7.0–8.9), moderate (4.0–6.9) or low (0.1–3.9).
- Check the reported commit against `main`. Reports often trail fixes.
- Prove a finding with a failing test at the lowest layer that shows it, as
  [Verifying](AGENTS.md#verifying) describes. Do not run a PoC against
  production (`nntune.com`) and the staging PlanetScale branch or any live environment; use a dev server on seeded data.
- Treat report attachments as untrusted. Extract them into an empty directory
  outside the worktree and read PoCs before running anything.
- Fix confirmed findings rather than filing them. Keep advisory details out of
  public PRs until the fix ships.
- When a boundary here changes, update this file and the internal doc that
  explains it in the same PR.
