#!/bin/bash
# selftest.sh LANDED [OTHER-PR-HEAD]: shows what make-rollback.sh keeps and where it stops. Only loose commits, no branch changes.
set -u; here=$(cd "$(dirname "$0")" && pwd); L=$(git rev-parse "$1"); M=$(git rev-parse "$L^1"); bad=0; T=$(mktemp -d); trap 'rm -rf $T' EXIT
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@localhost GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@localhost
# edit PARENT FILE SED: PARENT with FILE changed
edit() { (export GIT_INDEX_FILE=$T/i; git read-tree "$1"; b=$(git show "$1:$2" | sed "$3" | git hash-object -w --stdin); [ "$b" != "$(git rev-parse "$1:$2")" ] || { echo "no edit in $2" >&2; exit 9; }; git update-index --cacheinfo "100644,$b,$2"; git commit-tree "$(git write-tree)" -p "$1" -m later); }
want() { # NAME EXPECTED-EXIT TEXT ARGS...
 n=$1 e=$2 t=$3; shift 3; o=$("$here/make-rollback.sh" "$@" 2>&1); r=$?; if [ $r = $e ] && grep -qF -- "$t" <<<"$o"; then echo "ok   $n (exit $r)"; else echo "FAIL $n (exit $r)"; echo "$o" | head; bad=1; fi; O=$o; }
want 'plain' 0 'tree ' "$L"; plain=$(awk '/^tree/{print $2}' <<<"$O")
want 'again gives the same tree' 0 "$plain" "$L" "$L"
api=$(edit "$L" workers/api/src/lib.rs '$a // later api'); web=$(edit "$api" apps/web/package.json '$a \ '); doc=$(edit "$web" README.md '$a later')
want 'later harmless changes to API, web and docs' 0 'workers/api/src/lib.rs' "$L" "$doc"; got=$(awk '/^tree/{print $2}' <<<"$O")
d=$(git diff --name-only "$plain" "$got" | tr '\n' ' '); [ "$d" = 'README.md apps/web/package.json workers/api/src/lib.rs ' ] && [ -z "$(git diff "$L" "$doc" | git patch-id --stable | cut -d' ' -f1 | grep -vxF "$(git diff "$plain" "$got" | git patch-id --stable | cut -d' ' -f1)")" ] && echo 'ok   the rollback differs from the plain one by exactly those changes' || { echo "FAIL kept: $d"; bad=1; }
same=$(edit "$L" workers/api/src/handlers.rs 's/pub(crate) fn refuse_older_page(/pub(crate) fn refuse_older_page( \/\/ later/')
want 'a later change on the same lines' 1 'touch the same lines' "$L" "$same"
want 'main without #3280' 1 'does not have #3280' "$M"
want 'a head without LANDED' 1 'does not contain' "$L" "$M"
want 'LANDED after #3280' 1 'already has #3280' "$api"
if [ $# -gt 1 ]; then t=$(git merge-tree --write-tree "$L" "$2") && m=$(git commit-tree "$t" -p "$L" -p "$2" -m other) && want "with $2 on top" 0 'tree ' "$L" "$m" && echo "$O" | sed 's/^/     /' || { echo "note: $2 itself conflicts with LANDED"; echo "$t" | tail -8; }; fi
exit $bad
