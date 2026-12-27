#!/bin/bash
# Run Playwright specs against the build that variant.sh serves, and print one "test" line per outcome.
# usage: spec.sh VARIANT TAG WORKERS PLAYWRIGHT_ARGS...   (output goes to $HOME/logs/VARIANT-TAG.log and .json)
# Exits with Playwright's code, 2 when nothing is served, or 3 when Playwright reported no outcome.
set -euo pipefail
[ $# -ge 3 ] || { sed -n 3p "$0"; exit 2; }
n=$1 tag=$2 w=$3; shift 3
log=$HOME/logs/$n-$tag.log report=$HOME/logs/$n-$tag.json
mkdir -p "$HOME/logs"
rm -f "$log" "$report"
docker exec "$n" curl -fs -o /dev/null http://localhost:4173/install || { echo "$n: no server"; exit 2; }
rc=0
docker exec -e PLAYWRIGHT_JSON_OUTPUT_FILE="$report" "$n" pnpm exec playwright test --reporter=list,json --output="/tmp/out-$tag" --trace=off --workers="$w" "$@" >"$log" 2>&1 || rc=$?
python3 - "$report" <<'PY' || { tail -20 "$log"; exit 3; }
import json, re, sys

def specs(suite):
    yield from suite.get('specs', [])
    for child in suite.get('suites', []):
        yield from specs(child)

try:
    report = json.load(open(sys.argv[1]))
except (OSError, ValueError) as error:
    sys.exit(f'no Playwright report: {error}')
finished = 0
for suite in report['suites']:
    for spec in specs(suite):
        for test in spec['tests']:
            outcome = {'expected': 'passed', 'unexpected': 'failed'}.get(test['status'], test['status'])
            finished += outcome != 'skipped'
            if outcome == 'failed':
                error = test['results'][-1].get('error', {})
                message = re.sub(r'\x1b\[[\d;]*m', '', error.get('message', '')).strip().split('\n')[0]
                outcome += f" at {error.get('location', {}).get('line')}, {message}"
            print(f"test {spec['line']} {spec['title']}: {outcome}")
if report['errors'] or not finished:
    sys.exit('Playwright did not finish any test, or stopped on an error outside the tests')
PY
exit $rc
