#!/usr/bin/env bash
set -euo pipefail
: "${INGEST_URL:?set INGEST_URL to the ingest worker base URL}"
: "${INGEST_GRANT:?set INGEST_GRANT to an ingest:write caller grant}"

for i in $(seq 1 11); do
  printf 'attempt %02d: ' "$i"
  curl -s --connect-timeout 10 -m 30 -o /dev/null -D - -w '%{http_code}\n' \
    -H 'content-type: application/json' \
    -H "authorization: Bearer $INGEST_GRANT" \
    -d '{"query":"burst probe","indexer_ref":"vault_idx_01-ab","categories":[],"limit":25,"page":0}' \
    "$INGEST_URL/v1/ingest/search" \
    | grep -iE '^[0-9]{3}$|^retry-after:' | tr '\n' ' '
  echo
done
