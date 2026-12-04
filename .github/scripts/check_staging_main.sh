#!/usr/bin/env bash
set -euo pipefail

expected=${1:?expected staging commit is required}
[[ "$expected" =~ ^[0-9a-f]{40}$ ]]

# Retry only the read. A successful response for another commit is final.
for delay in 0 1 2; do
  if (( delay )); then sleep "$delay"; fi
  if observed=$(timeout -k 1s 5s gh api --method GET \
      "repos/$GITHUB_REPOSITORY/git/ref/heads/main" --jq '.object.sha' 2>/dev/null); then
    if [[ "$observed" == "$expected" ]]; then exit 0; fi
    echo "::error::Protected main no longer matches the requested staging commit." >&2
    exit 1
  fi
done

echo "::error::Could not read the protected main commit from GitHub." >&2
exit 1
