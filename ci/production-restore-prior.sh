#!/usr/bin/env bash
# Put the recorded prior version back on a production Worker and prove it on three consecutive reads,
# 20 seconds apart, restoring up to three times whenever something else serves. A single read is not
# proof, because Wrangler can publish late after a timeout or a cancelled job.
# Usage: production-restore-prior.sh nntune-api|nntune-stream|nntune-mb-production
# Env: DEPLOY_TOKEN (Wrangler only), PRIOR_VERSION, RUNNER_TEMP and the provider read env.
set -uo pipefail
worker="$1" deploy_token="$DEPLOY_TOKEN"
unset DEPLOY_TOKEN
case "$worker" in
  nntune-api) mode=prior field=API_VERSION ;;
  nntune-stream) mode=prior-stream field=STREAM_VERSION ;;
  nntune-mb-production) mode=prior-mb field=MB_VERSION ;;
  *) exit 2 ;;
esac
interval="${RECONCILE_INTERVAL:-20}"
[[ "$PRIOR_VERSION" =~ ^[0-9a-f-]{36}$ && "$interval" =~ ^[0-9]+$ ]] || exit 2
restores=0 stable=0
for _ in $(seq 1 12); do
  serving="$(timeout 60 node ci/production-feature-arm.mjs "$mode" | sed -n "s/^$field=//p")"
  if [[ "$serving" == "$PRIOR_VERSION" ]]; then
    stable=$(( stable + 1 ))
    if (( stable >= 3 )); then exit 0; fi
  else
    stable=0
    if [[ -n "$serving" ]] && (( restores < 3 )); then
      restores=$(( restores + 1 ))
      echo "::error::$worker is not serving the recorded prior version. Restoring it."
      CLOUDFLARE_API_TOKEN="$deploy_token" timeout 300 ci/locked-wrangler/npx wrangler rollback "$PRIOR_VERSION" \
        --name "$worker" --message "feature-arm restore ${GITHUB_RUN_ID:-local}" -y \
        > "$RUNNER_TEMP/$worker-wrangler-rollback" 2>&1
    fi
  fi
  sleep "$interval"
done
echo "::error::The prior $worker version is not confirmed serving after reconciliation. Reconcile immediately."
exit 1
