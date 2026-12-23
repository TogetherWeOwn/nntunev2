#!/bin/bash
# Replay the kit on two new Boat machines, from a fresh clone of the commit that is checked out here. Push the commit first.
# usage: replay.sh BOX_A BOX_B
set -euo pipefail
[ $# = 2 ] || { sed -n 3p "$0"; exit 2; }
a=$1 b=$2 kit=$(cd "$(dirname "$0")" && pwd) failed=0
sha=$(git -C "$kit" rev-parse HEAD)
bx() { "$kit/bx" "$@"; }
expect() { # LABEL EXIT_CODE COMMAND...
	local label=$1 want=$2 got=0; shift 2
	out=$("$@" 2>&1) || got=$?
	if [ "$got" = "$want" ]; then echo "ok    $label: exit $got"; else echo "FAIL  $label: exit $got, expected $want"; echo "$out"; failed=1; fi
}

for round in 1 2 3 4; do
	bx "$a" bg "race$round" 'echo for A' >/dev/null & pa=$!
	bx "$b" bg "race$round" 'echo for B' >/dev/null & pb=$!
	wait $pa; wait $pb
	bx "$a" wait "race$round" 30 >/dev/null; bx "$b" wait "race$round" 30 >/dev/null
	expect "round $round, machine A ran its own job" 0 bx "$a" sh "grep -x 'for A' race$round.log"
	expect "round $round, machine B ran its own job" 0 bx "$b" sh "grep -x 'for B' race$round.log"
done

clone="git clone -q --filter=blob:none https://github.com/TogetherWeOwn/nntunev2.git nn && git -C nn checkout -q $sha"
charts=catalogue_charts::postgres_tests::charts_count_public_plays_of_enough_members_and_nothing_else
fix=942260a628b4d5aecaa53c1588acca7b42f5e708 panel=apps/web/src/lib/shell/WhatsNew.svelte spec=apps/web/tests/whats-new.spec.ts

bx "$a" bg pass "set -e; $clone; bash nn/scripts/boat/setup.sh; DB=nntune_ci nn/scripts/boat/box-test.sh nn pass-test.log $charts"
bx "$b" bg prepare "set -e; $clone
	for part in specs/$spec mutant/$panel broken/$panel; do mkdir -p in/\$(dirname \$part); git -C nn show $fix:\${part#*/} > in/\$part; done
	sed -i 's/(requestsPending ||= withRequests)/(requestsPending = withRequests)/' in/mutant/$panel
	grep -q '(requestsPending = withRequests)' in/mutant/$panel
	echo '{#if}' >> in/broken/$panel"
expect 'clone and prepare the variants' 0 bx "$b" wait prepare 120
v=nn/scripts/boat/variant.sh s=nn/scripts/boat/spec.sh
bx "$b" bg base "$v base $fix^ in/specs && $s base replay 1 tests/whats-new.spec.ts"
bx "$b" bg mutant "$v mutant $fix in/specs in/mutant && $s mutant replay 1 tests/whats-new.spec.ts"
expect 'spec fails on the base' 1 bx "$b" wait base 300
bx "$b" bg fix "$v fix $fix in/specs && $s fix replay 1 tests/whats-new.spec.ts"
expect 'spec fails on the mutant' 1 bx "$b" wait mutant 300
bx "$b" bg broken "$v broken $fix in/broken"
expect 'spec passes on the fix' 0 bx "$b" wait fix 300
expect 'a variant that does not build fails' 1 bx "$b" wait broken 300
expect 'the broken variant stopped at its build' 0 bx "$b" sh 'grep "build failed" broken.log'
expect 'a spec without a served variant fails' 2 bx "$b" sh "$s broken replay 1 tests/whats-new.spec.ts"
for name in base mutant fix; do echo "      $name: $(bx "$b" sh "grep -E '^  [0-9]+ (passed|failed)' logs/$name-replay.log | xargs")"; done

expect 'a PostgreSQL test passes' 0 bx "$a" wait pass 600
bx "$a" bg wrong-db "nn/scripts/boat/box-test.sh nn wrong-db-test.log $charts"
expect 'the same test fails on a database it refuses' 101 bx "$a" wait wrong-db 120
bx "$a" bg none 'nn/scripts/boat/box-test.sh nn none-test.log no_such_test'
expect 'a filter that matches no test fails' 3 bx "$a" wait none 120
echo "      $(bx "$a" sh "grep -h '^test result' pass-test.log")"
expect 'a wait that runs out of time fails' 124 bx "$a" wait never-started 0

[ $failed = 0 ] && echo "replay passed at $sha"
exit $failed
