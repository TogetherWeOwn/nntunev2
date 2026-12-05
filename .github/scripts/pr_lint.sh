#!/usr/bin/env bash
set -euo pipefail

conventional_title() {
  printf '%s' "$1" | python3 -I -c '
import re, sys
title = sys.stdin.read()
sys.exit(0 if len(title) <= 100 and re.match(
    r"^(feat|fix|perf|refactor|test|docs|build|ci|chore|revert|style|security)(\(.+\))?: .*[^.]$", title
) else 1)
'
}

case "$EVENT_NAME" in
  merge_group)
    echo "pr-lint: merge_group title was checked on the PR head"
    ;;
  push)
    subjects="$(python3 -I -c 'import json,sys; print("\n".join(c["message"].split("\n")[0] for c in (json.load(sys.stdin) or [])))' <<< "$EVENT_COMMITS")"
    fail=0
    while IFS= read -r subject; do
      [ -z "$subject" ] && continue
      if ! conventional_title "$subject"; then
        echo "::error::Non-conventional commit subject on main: $subject"
        fail=1
      fi
    done <<< "$subjects"
    if [ "$fail" != 0 ]; then
      exit "$fail"
    fi
    ;;
  pull_request|workflow_dispatch)
    if [ "$EVENT_NAME" = workflow_dispatch ]; then
      title="$(gh api "repos/$REPO/pulls/$INPUT_PR" --jq '.title')"
    else
      title="$EVENT_TITLE"
    fi
    if ! conventional_title "$title"; then
      echo "::error::PR title must use a supported conventional commit type, fit in 100 characters and omit a trailing period."
      exit 1
    fi
    ;;
  *)
    exit 1
    ;;
esac

# Check workflow demand policy.
python3.12 -I -m venv "$RUNNER_TEMP/workflow-guard"
python="$RUNNER_TEMP/workflow-guard/bin/python"
"$python" -I -m pip --isolated install --no-deps --only-binary=:all: --require-hashes \
  -r /dev/stdin <<<'PyYAML==6.0.3 --hash=sha256:ba1cc08a7ccde2d2ec775841541641e4548226580ab850948cbfda66a1befcdc'
"$python" -I ci/ci_workflow_guard.py .
"$python" -I -m unittest discover -s ci -p test_ci_workflow_guard.py
"$python" -I -m unittest discover -s .github/scripts -p test_review_tier.py
