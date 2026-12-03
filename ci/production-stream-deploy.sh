#!/usr/bin/env bash
# Deploy a rendered production Stream config and reconcile the outcome against what actually serves.
# Wrangler can publish and then fail, or publish after a timeout, so its exit code never decides alone.
# Usage: production-stream-deploy.sh STATE CONFIG [SECRETS_FILE]
# Env: DEPLOY_TOKEN (Wrangler only), PRIOR_VERSION, JOB_DEADLINE, RUNNER_TEMP and the readback env.
set -euo pipefail
state="$1" config="$2" secrets="${3:-}"
deploy_token="$DEPLOY_TOKEN"
unset DEPLOY_TOKEN
[[ "$state" =~ ^(arm|off)$ && "$PRIOR_VERSION" =~ ^[0-9a-f-]{36}$ && "$JOB_DEADLINE" =~ ^[0-9]+$ ]]
interval="${STREAM_RECONCILE_INTERVAL:-20}"
[[ "$interval" =~ ^[0-9]+$ ]]
export WRANGLER_LOG_PATH="$RUNNER_TEMP/production-stream-wrangler.log"
# Recovery reserve: deploy 600 + readback 180 + reconciliation up to 1860, plus margin.
if (( JOB_DEADLINE - $(date +%s) < 3000 )); then
  echo '::error::Too little job time remains to deploy Stream and still recover. Nothing was activated.'
  exit 1
fi
deploy=()
if [[ -n "$secrets" ]]; then deploy=(--secrets-file "$secrets"); fi
deployed=true
CLOUDFLARE_API_TOKEN="$deploy_token" timeout 600 ci/locked-wrangler/npx wrangler deploy --config "$config" "${deploy[@]}" \
  > "$RUNNER_TEMP/production-stream-wrangler-output" 2>&1 || deployed=false
if [[ -n "$secrets" && -e "$secrets" ]] && ! rm -- "$secrets"; then deployed=false; fi
if [[ "$deployed" == true ]] && timeout 180 node ci/production-feature-arm.mjs "stream-readback:$state"; then
  exit 0
fi
# A single read is not proof: require the prior version on three consecutive reads, restoring it up to
# three times whenever something else serves.
restores=0 stable=0
for _ in $(seq 1 12); do
  serving="$(timeout 60 node ci/production-feature-arm.mjs prior-stream | sed -n 's/^STREAM_VERSION=//p' || true)"
  if [[ "$serving" == "$PRIOR_VERSION" ]]; then
    stable=$(( stable + 1 ))
    if (( stable >= 3 )); then break; fi
  else
    stable=0
    if [[ -n "$serving" ]] && (( restores < 3 )); then
      restores=$(( restores + 1 ))
      echo '::error::Stream playback state not confirmed. Restoring the prior serving version.'
      CLOUDFLARE_API_TOKEN="$deploy_token" timeout 300 ci/locked-wrangler/npx wrangler rollback "$PRIOR_VERSION" \
        --name nntune-stream --message "feature-arm restore ${GITHUB_RUN_ID:-local}" -y \
        > "$RUNNER_TEMP/production-stream-wrangler-rollback" 2>&1 || true
    fi
  fi
  sleep "$interval"
done
if (( stable >= 3 )); then
  echo "::error::$state was not confirmed. The prior Stream version serves at 100% on three consecutive reads."
else
  echo '::error::The prior Stream version is not confirmed serving after reconciliation. Reconcile immediately.'
fi
exit 1
