#!/usr/bin/env bash
set -euo pipefail

expected=${1:?expected staging commit is required}
[[ "$expected" =~ ^[0-9a-f]{40}$ ]]

# Git ref advertisement keeps this live check off the GitHub REST quota.
# Scope the Actions credential to GitHub and pass it outside the argument list.
[[ "$GITHUB_REPOSITORY" == TogetherWeOwn/nntunev2 ]]
auth=$(printf 'x-access-token:%s' "${GH_TOKEN:?GitHub token is required}" | base64 -w0)
if ! observed=$(STAGING_GIT_AUTH="Authorization: Basic $auth" GIT_TERMINAL_PROMPT=0 \
    timeout -k 1s 5s git -c credential.helper= -c http.followRedirects=false \
      --config-env=http.https://github.com/.extraheader=STAGING_GIT_AUTH \
      ls-remote --exit-code --refs "https://github.com/$GITHUB_REPOSITORY.git" refs/heads/main 2>/dev/null); then
  echo "::error::Could not read the protected main commit from GitHub." >&2
  exit 1
fi

if [[ "$observed" != "$expected"$'\trefs/heads/main' ]]; then
  echo "::error::Protected main no longer matches the requested staging commit." >&2
  exit 1
fi
