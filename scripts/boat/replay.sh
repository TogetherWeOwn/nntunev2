#!/bin/bash
# Replay the kit on two new Boat machines, from a fresh clone of the commit that is checked out here. Push the commit first.
# usage: replay.sh BOX_A BOX_B
set -euo pipefail
[ $# = 2 ] || { sed -n 3p "$0"; exit 2; }
a=$1 b=$2 kit=$(cd "$(dirname "$0")" && pwd) failed=0
sha=$(git -C "$kit" rev-parse HEAD)
bx() { "$kit/bx" "$@"; }
job() { bx "$1" bg "$2" "$3" >/dev/null; }
expect() { # LABEL EXIT_CODE COMMAND...
	local label=$1 want=$2 got=0 out; shift 2
	out=$("$@" 2>&1) || got=$?
	if [ "$got" = "$want" ]; then echo "ok    $label: exit $got"; else echo "FAIL  $label: exit $got, expected $want"; echo "$out"; failed=1; fi
}
expect_outcomes() { # VARIANT
	local out
	if out=$(bx "$b" sh "grep '^test ' $1.log") && out=$(diff "$kit/expected/$1.txt" - <<<"$out"); then
		echo "ok    $1 has exactly the outcomes in expected/$1.txt"
	else
		echo "FAIL  $1 does not have the outcomes in expected/$1.txt"; echo "$out"; failed=1
	fi
}

for round in 1 2 3 4; do
	job "$a" "race$round" 'echo for A' & pa=$!
	job "$b" "race$round" 'echo for B' & pb=$!
	wait $pa; wait $pb
	bx "$a" wait "race$round" 30 >/dev/null; bx "$b" wait "race$round" 30 >/dev/null
	expect "round $round, machine A ran its own job" 0 bx "$a" sh "grep -x 'for A' race$round.log"
	expect "round $round, machine B ran its own job" 0 bx "$b" sh "grep -x 'for B' race$round.log"
done
job "$a" reuse 'until [ -e go ]; do sleep .1; done; exit 5'
expect 'a second start under a running name fails' 75 bx "$a" bg reuse 'exit 7'
bx "$a" sh 'touch go' >/dev/null
expect 'the running job keeps its own result' 5 bx "$a" wait reuse 30
job "$a" reuse 'exit 7'
expect 'a finished name can be used again' 7 bx "$a" wait reuse 30

clone="git clone -q --filter=blob:none https://github.com/TogetherWeOwn/nntunev2.git nn && git -C nn checkout -q $sha"
charts=catalogue_charts::postgres_tests::charts_count_public_plays_of_enough_members_and_nothing_else
fix=942260a628b4d5aecaa53c1588acca7b42f5e708 panel=apps/web/src/lib/shell/WhatsNew.svelte spec=apps/web/tests/whats-new.spec.ts
box_test=nn/scripts/boat/box-test.sh variant=nn/scripts/boat/variant.sh run_spec=nn/scripts/boat/spec.sh

job "$a" pass "set -e; $clone; bash nn/scripts/boat/setup.sh; DB=nntune_ci $box_test nn pass-test.log $charts"
job "$b" prepare "set -e; $clone
	for part in specs/$spec mutant/$panel broken/$panel; do mkdir -p in/\$(dirname \$part); git -C nn show $fix:\${part#*/} > in/\$part; done
	sed -i 's/(requestsPending ||= withRequests)/(requestsPending = withRequests)/' in/mutant/$panel
	grep -q '(requestsPending = withRequests)' in/mutant/$panel
	echo '{#if}' >> in/broken/$panel"
expect 'clone and prepare the variants' 0 bx "$b" wait prepare 120
variant_job() { # NAME REF OVERLAY...
	job "$b" "$1" "$variant $* && $run_spec $1 replay 1 tests/whats-new.spec.ts"
}
variant_job base "$fix^" in/specs
variant_job mutant "$fix" in/specs in/mutant
expect 'spec fails on the base' 1 bx "$b" wait base 300
variant_job fix "$fix" in/specs
expect 'spec fails on the mutant' 1 bx "$b" wait mutant 300
variant_job broken "$fix" in/specs in/broken
expect 'spec passes on the fix' 0 bx "$b" wait fix 300
expect 'a failed build is not a failed spec' 2 bx "$b" wait broken 300
expect 'the broken variant stopped at its build' 0 bx "$b" sh "grep 'build failed' broken.log"
expect 'a spec without a served variant fails' 2 bx "$b" sh "$run_spec broken replay 1 tests/whats-new.spec.ts"
expect 'a run without outcomes is not a failed spec' 3 bx "$b" sh "$run_spec fix none 1 tests/no-such.spec.ts"
for name in base mutant fix; do expect_outcomes $name; done

expect 'a PostgreSQL test passes' 0 bx "$a" wait pass 600
expect 'that test is the one that ran' 0 bx "$a" sh "grep '^test $charts ' pass-test.log && grep '^test result: ok. 1 passed; 0 failed' pass-test.log"
job "$a" wrong-db "$box_test nn wrong-db-test.log $charts"
expect 'the same test fails on a database it refuses' 101 bx "$a" wait wrong-db 120
expect 'it failed on the database name' 0 bx "$a" sh "grep 'right: Some(\"nntune_ci\")' wrong-db-test.log"
job "$a" none "$box_test nn none-test.log no_such_test"
expect 'a filter that matches no test fails' 3 bx "$a" wait none 120
job "$a" no-build "echo 'compile_error!(\"broken\");' >> nn/workers/api/src/lib.rs; $box_test nn no-build-test.log $charts"
expect 'a failed compile is not a failed test' 3 bx "$a" wait no-build 120
expect 'a wait that runs out of time fails' 124 bx "$a" wait never-started 0

[ $failed = 0 ] && echo "replay passed at $sha"
exit $failed
