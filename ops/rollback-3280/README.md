# The way back of #3280

`make-rollback.sh LANDED [TOP]` prints the commit that takes back the API of #3280 on top of `TOP`. It keeps the web app of #3280, its page check in the API, and everything else that `main` has. It stops on a conflict. It changes no branch and pushes nothing.

- `page-check.patch`: the page check, as in #3280.
- `selftest.sh LANDED [OTHER-PR-HEAD]`: what the script keeps, and where it stops.
- `order/run.sh BEFORE LANDED BACK`: the release and the way back in order, with the real sites, API and PostgreSQL.
- `ci_job.py JOB [key=value]`: one job of `ci.yml` on a commit that has no pull request.

This branch is not for `main`.
