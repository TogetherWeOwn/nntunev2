# The way back of #3280

`make-rollback.sh LANDED [TOP]` prints the commit that takes back the API of #3280 on top of `TOP`. It keeps the web app of #3280, its page check in the API, and everything else that `main` has. It stops on a conflict. It changes no branch and pushes nothing.

- `page-check.patch`: the page check, as in #3280.
- `selftest.sh LANDED [OTHER-PR-HEAD]`: what the script keeps, and where it stops.
- `order/run.sh BEFORE LANDED BACK`: the release and the way back in order, with the real sites, API and PostgreSQL.
- `ci_job.py JOB [key=value]`: one job of `ci.yml` on a commit that has no pull request.

This branch is not for `main`.

## Result of December 27, 2026

#3280 at `d1c9364f7`, merged into `main` at `fd09e0c7d` as the stand-in `699c89d8c`. Rollback: `ead08517a082a5967cead52bcb01a4bd1aa05495`, tree `e9bf01f91274eaef60fac755d973ee65bf471c58`, on `rollback/3280-2`. All on GitHub runners.

| Run | Result |
|---|---|
| `selftest.sh` | all as wanted, also with #3332 at `d2bc52745` on top |
| CI job `api` | 17 steps, 0 failed |
| CI job `api-migrations`, `retry` and `schema` | 15 and 29 steps, 0 failed |
| CI jobs `web-checks` and `web-build` | pass |
| `web-e2e` 1 to 8, in CI's image | 1,499 passed, 0 failed |
| `order/run.sh` | 27 of 27 |

What the order test shows:
- An old page has all 24 kinds of write refused, on the released API and after the way back. One reload makes it work.
- A page of the release that one member left open stores nothing of theirs for the next member, in both orders, also when browser storage refused the sign-in. A queue stays with its owner.
- After the way back a reload offers Save again, and a second Save makes a duplicate, as on `main` before #3280.
- A playlist that only the browser has waits during the way back and arrives once after the next release.

Not covered: a real deploy, Firefox and WebKit, and the 65 account-switch timings against the real API, which ran on an earlier head.
