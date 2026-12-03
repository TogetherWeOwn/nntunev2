#!/usr/bin/env bash
# Put the recorded prior version back on a production Worker and prove it on three consecutive reads,
# 20 seconds apart, restoring up to three times whenever something else serves. A single read is not
# proof, because Wrangler can publish late after a timeout or a cancelled job.
# Usage: production-restore-prior.sh nntune-api|nntune-stream
# Env: DEPLOY_TOKEN (Wrangler only), PRIOR_VERSION, RUNNER_TEMP, the provider read env and optionally
# RESTORE_BUDGET, a wall-clock bound in seconds that caps every provider call.
set -uo pipefail
worker="$1" deploy_token="$DEPLOY_TOKEN"
unset DEPLOY_TOKEN
case "$worker" in
  nntune-api) mode=prior field=API_VERSION ;;
  nntune-stream) mode=prior-stream field=STREAM_VERSION ;;
  *) exit 2 ;;
esac
interval="${RECONCILE_INTERVAL:-20}" budget="${RESTORE_BUDGET:-3600}"
[[ "$PRIOR_VERSION" =~ ^[0-9a-f-]{36}$ && "$interval" =~ ^[0-9]+$ && "$budget" =~ ^[0-9]+$ ]] || exit 2
end=$(( SECONDS + budget ))
# The smaller of a call's own timeout and the time left in the budget.
bound() { local left=$(( end - SECONDS )); (( left > 0 )) || return 1; echo $(( left < $1 ? left : $1 )); }
restores=0 stable=0
for _ in $(seq 1 12); do
  limit=$(bound 60) || break
  serving="$(timeout "$limit" node ci/production-feature-arm.mjs "$mode" | sed -n "s/^$field=//p")"
  if [[ "$serving" == "$PRIOR_VERSION" ]]; then
    stable=$(( stable + 1 ))
    if (( stable >= 3 )); then exit 0; fi
  else
    stable=0
    if [[ -n "$serving" ]] && (( restores < 3 )); then
      restores=$(( restores + 1 ))
      echo "::error::$worker is not serving the recorded prior version. Restoring it."
      limit=$(bound 300) || break
      CLOUDFLARE_API_TOKEN="$deploy_token" timeout "$limit" ci/locked-wrangler/npx wrangler rollback "$PRIOR_VERSION" \
        --name "$worker" --message "feature-arm restore ${GITHUB_RUN_ID:-local}" -y \
        > "$RUNNER_TEMP/$worker-wrangler-rollback" 2>&1
    fi
  fi
  sleep "$interval"
done
echo "::error::The prior $worker version is not confirmed serving after reconciliation. Reconcile immediately."
exit 1
