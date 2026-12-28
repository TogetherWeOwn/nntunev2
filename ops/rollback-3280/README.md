# The way back of #3280

`make-rollback.sh LANDED [TOP]` prints the commit that takes back the API of #3280 on top of `TOP`. It keeps the web app of #3280, the API checks that web app needs, and everything else that `main` has. It stops on a conflict. It changes no branch and pushes nothing.

- `api-checks.patch`: what the kept web app needs from the API, as in #3280.
  - An older page cannot write (`412`).
  - Both imports, of saved albums and of playlists, accept the sign-in the page names and are made only for that one.
  - Every other library, playlist and queue write that names a sign-in is made only for that one.
- `selftest.sh LANDED [OTHER-PR-HEAD]`: what the script keeps, and where it stops.
- `order/run.sh BEFORE LANDED BACK [TESTS]`: the release and the way back in order, with the real sites, API and PostgreSQL.
- `ci_job.py JOB [key=value]`: one job of `ci.yml` on a commit that has no pull request.

This branch is not for `main`.

## Result of December 28, 2026

#3280 at `d1c9364f7`, merged into `main` at `37895a369` as the stand-in `cad537fe8`. Rollback: `6da4ade49134d9789a597fa748efec9ec721a11b`, tree `0a1493b23d4671313be92560daa8c66627be1741`, on `rollback/3280-4`. All on GitHub runners.

| Run | Result |
|---|---|
| `selftest.sh` | all as wanted, also with #3332 at `d2bc52745` on top |
| CI job `api` | 17 steps, 0 failed |
| CI job `api-migrations`, `retry` and `schema` | 15 and 29 steps, 0 failed |
| CI jobs `web-checks` and `web-build` | pass |
| `web-e2e` 1 to 8, in CI's image | 1,499 passed, 0 failed |
| `order/run.sh` | 42 of 42 |
| Control: tests 11 to 15 on the rollback before, `ead08517a` | 4 of 15 fail, as wanted |

`ead08517a` must not be used. It lost an album saved in a new tab, because the API of `main` refuses the import of the kept web app.

What the order test shows:
- An old page has all 24 kinds of write refused, on the released API and after the way back. One reload makes it work.
- A page of the release that one member left open stores nothing of theirs for the next member, in both orders, also when browser storage refused the sign-in. A queue stays with its owner. A waiting album save is stored for nobody else.
- An album saved in a new tab is stored on `main`, on the release and after the way back, and is still there after the next release.
- One member goes through saving, pinning, following, hiding and all playlist actions. The API refuses none of it.
- A playlist that only the browser has arrives once, also after the way back and the next release.
- After the way back a reload offers Save again, and a second Save makes a duplicate, as on `main` before #3280.

Two requests of the kept web app get `404` after the way back, and it copes with both: `POST /v1/me/playlists/import/key` and `DELETE /v1/me/likes/session`. A change of public or private whose answer is lost can then show "Visibility unknown" until the next release.

Not covered: a real deploy, Firefox and WebKit, and the 65 account-switch timings against the real API, which ran on an earlier head.
