#!/usr/bin/env bash
set -euo pipefail
umask 077
ulimit -f 128
docker run --rm --init --cap-drop=ALL --security-opt=no-new-privileges \
  --user pwuser -e HOME=/tmp -e CF_ACCESS_CLIENT_ID -e CF_ACCESS_CLIENT_SECRET \
  -e QA_AUTH_TOKEN -e COMPARISON_FIXTURE -v "$GITHUB_WORKSPACE:/src:ro" -w /tmp \
  mcr.microsoft.com/playwright:v1.65.1-noble@sha256:1507cbfc550a63a6b7396791ca4f00df17beb56342d2447b3f106c306f525579 \
  bash -ceu '
    mkdir -p trial/e2e/private-staging trial/fixtures/synthetic-flac/private-staging
    cp /src/e2e/package{,-lock}.json trial/e2e/
    cp /src/e2e/private-staging/measure-first-byte.mjs trial/e2e/private-staging/
    cp /src/fixtures/synthetic-flac/private-staging/tone-b.flac trial/fixtures/synthetic-flac/private-staging/
    cd trial/e2e
    npm ci --ignore-scripts --no-audit --before="$(date -u -d "3 days ago" +%FT%TZ)" >&2
    node private-staging/measure-first-byte.mjs
  ' > "$RUNNER_TEMP/audio-${1:?}.json"
