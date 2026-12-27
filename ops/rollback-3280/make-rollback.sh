#!/bin/bash
# make-rollback.sh LANDED [TOP]
# Makes the commit that takes back the API of #3280 on top of TOP, and prints it. It changes no branch and pushes nothing.
# Run it in a clone. LANDED is the commit that brought #3280 to main (squash or merge); its first parent is main before it.
# TOP is the head of main to go back from. Without it, that is LANDED.
#   workers/api   as in main before #3280, plus what the web app of #3280 needs from it (api-checks.patch):
#                 writes of older pages are refused, both imports take the sign-in that they name, and every write that names a sign-in is made only for that one
#   all else      as in TOP, with the web app of #3280
# TRAILER, if set, becomes the last paragraph of the commit message.
# What main changed after LANDED stays, in workers/api too. If such a change and the way back touch the same lines, it stops.
set -euo pipefail
export GIT_AUTHOR_NAME=${GIT_AUTHOR_NAME:-$(git config user.name || echo rollback)} GIT_AUTHOR_EMAIL=${GIT_AUTHOR_EMAIL:-$(git config user.email || echo rollback@localhost)}
export GIT_COMMITTER_NAME=${GIT_COMMITTER_NAME:-$GIT_AUTHOR_NAME} GIT_COMMITTER_EMAIL=${GIT_COMMITTER_EMAIL:-$GIT_AUTHOR_EMAIL}
stop() { echo "STOPPED: $*" >&2; exit 1; }
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd); [ $# -ge 1 ] || stop "usage: make-rollback.sh LANDED [TOP]"
landed=$(git rev-parse --verify "$1^{commit}"); before=$(git rev-parse --verify "$landed^1"); top=$(git rev-parse --verify "${2:-$landed}^{commit}")
git merge-base --is-ancestor "$landed" "$top" || stop "$top does not contain $landed"
grep -q 'fn refuse_older_page' <(git show "$landed:workers/api/src/handlers.rs") || stop "$landed does not have #3280"
! grep -q 'fn refuse_older_page' <(git show "$before:workers/api/src/handlers.rs") || stop "$before already has #3280, LANDED must be the commit that brought it"
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT; export GIT_INDEX_FILE=$work/index
# LANDED with the API of before, and the checks on it.
git read-tree "$landed"; git ls-files -z workers/api | git update-index -z --force-remove --stdin; git read-tree --prefix=workers/api/ "$before:workers/api"
git apply --cached --3way "$here/api-checks.patch" 2> "$work/log" || { cat "$work/log" >&2; stop "the checks do not fit the API of $before"; }
[ -z "$(git ls-files -u)" ] || stop "the checks do not fit the API of $before"
back=$(git commit-tree "$(git write-tree)" -p "$landed" -m "go back from $landed")
unset GIT_INDEX_FILE
# Three ways: from LANDED to TOP, and from LANDED to that. Outside workers/api only TOP differs.
tree=$(git merge-tree --write-tree --name-only --merge-base "$landed" "$top" "$back") || { echo "$tree" | tail -n +2 >&2; stop "a later change on main and the way back touch the same lines"; }
[ -z "$(git diff --name-only "$top" "$tree" -- . ':!workers/api')" ] || stop "something outside workers/api would change"
[ -z "$(git diff --name-only "$landed" "$tree" -- apps/web | grep -vxFf <(git diff --name-only "$landed" "$top" -- apps/web; echo -) || true)" ] || stop "the web app of #3280 would change"
for text in 'pub(crate) fn refuse_older_page' 'pub(crate) const PAGE_HEADER'; do grep -qF "$text" <(git show "$tree:workers/api/src/handlers.rs") || stop "the page check is missing"; done
for f in member_library member_playlists_http; do [ "$(git show "$tree:workers/api/src/$f.rs" | grep -cE '^    session_binding: Option<String>,|require_import_binding\(')" = 2 ] || stop "an import does not check its sign-in"; done
[ "$(git show "$tree:workers/api/src/member_library.rs" | grep -c 'authenticate_write(ctx, req, expected)')" = 3 ] || stop "a save does not check its sign-in"
grep -qF 'sign_in.map(|named| require_session_binding' <(git show "$tree:workers/api/src/member_playlists_http.rs") || stop "a playlist write does not check its sign-in"
[ "$(git show "$tree:workers/api/src/worker_entry.rs" | grep -c 'handlers::refuse_older_page(')" = 2 ] || stop "the page check is not called in both places"
commit=$(git commit-tree "$tree" -p "$top" -m "revert(api): take back the API of #3280, keep its web app and the checks that it needs" -m "The API is that of $before with the page check and the sign-in checks of #3280, and what main changed after $landed. The web app and everything else stay as they are. Old pages can still not write, and imports of the kept web app are taken." ${TRAILER:+-m "$TRAILER"})
later=$(git diff --name-only "$landed" "$top" -- workers/api)
echo "commit $commit"; echo "tree   $tree"; echo "main before #3280 $before"; echo "goes back from    $top"
[ -z "$later" ] || { echo "Kept from later changes to workers/api, so test them on it:"; echo "$later" | sed 's/^/  /'; }
git diff --stat "$before" "$commit" -- workers/api
