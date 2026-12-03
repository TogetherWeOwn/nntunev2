## What changed

-

## Why

-

## How tested

<!-- Describe the test plan and observations available when authoring this PR.
Post later exact-head CI results and independent reviews in the PR conversation
using scripts/post_pr_evidence.py (see CONTRIBUTING.md). Update Attestation when
its claims, test mappings or risk change. -->

- [ ] ≤ ~400 counted lines, or a split plan / `Size justification:` line
  (see `CONTRIBUTING.md`)
- [ ] Manual / staging notes (if applicable):

## Staging migration

<!-- Required if this PR adds or changes migrations/*.sql (docs/ops.md, "Staging migrations").
Apply to staging before merge with .github/scripts/apply_migration.py (it records the
schema_migrations row; the staging gate verifies staging against the manifest, not this
text). State the apply state here for reviewers, e.g.:
Staging migration: 0026_example.sql — applied YYYY-MM-DD by <who>
Staging migration: pending (blocked on <ticket>)
If this PR renames a migration staging already has, the rename must be byte-identical
(filename only, not even the header) and its manifest entry needs
renamed_from = [{ file = "<old>", sha256 = "<same sha>" }] (migrations-staging checks).
Otherwise delete this section. -->

## Attestation

<!-- SHADOW / WARN only. Fill every field; retain the exact heading/field/bullet syntax.
Use .github/review-tiers.yml and CONTRIBUTING.md to choose the tier.
T0 covers sensitive or unclassified paths and critical behavior.
T1 covers classified ordinary paths, including docs.
Review both sides of renames and all deletions. The highest floor applies.
Declare T0 for critical behavior even in an ordinary path, including public endpoints,
untrusted input parsing, tenant isolation, or weakened or deleted tests, snapshots or gates.

Claims: one behavior claim per C-number. For docs, state the documentation-only claim.
Tests: one line per claim/test mapping; repository-relative path, optional ::test_name.
Every claimed test file must be added/modified/renamed in this PR, not removed or merely present
elsewhere in the repository. Inline tests in source files are allowed. Existing unchanged tests
belong in Verification, not this field. Duplicate mapping lines for multiple tests/claims.
failed_before=yes|no|not-run describes what you actually observed. No invented red-before proof.
proof= names the command/result/mutant or other evidence; never executes from this text.
For documentation-only changes, use: - none | reason=Documentation-only, with no behavior change.
State the verification performed in How tested.
The validator checks shape and changed-file references, NOT test execution or truth of claims.

High-risk checklist: keep D1-D8. Replace each placeholder with evidence or
not-applicable plus a concrete reason. For T0 all boxes must be checked; never blindly check them.
Use plain one-line text (no | delimiter inside test fields). Keep attestation unfenced and visible.
-->

risk_tier: <T0|T1>

### Claims

- C1: <behavior guaranteed by this change>

### Tests

- C1 | test=<path/to/test_file>::<test_name> | failed_before=not-run | proof=<command and observed result>

### High-risk checklist

- [ ] D1: <secret sinks, redaction and log/artifact exposure>
- [ ] D2: <authentication, authorization and cross-principal/oracle cases>
- [ ] D3: <migrations, grants, restore, erasure and state integrity>
- [ ] D4: <input bounds, query limits, retries and resource caps>
- [ ] D5: <concurrency, lost writes, replay and single-use effects>
- [ ] D6: <pinned dependencies/actions and test/guard wiring>
- [ ] D7: <failure propagation, non-empty evidence and honest verdicts>
- [ ] D8: <malformed shapes, Unicode, parsing and host validation>

## Secrets affirmation

- [ ] No secrets/credentials in code, fixtures, logs, or screenshots
- [ ] Fixtures use synthetic creds only (or N/A if no fixtures)
