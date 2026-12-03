#!/usr/bin/env bash
# Deploy a rendered production Stream config and reconcile the outcome against what actually serves.
# Wrangler can publish and then fail, or publish after a timeout, so its exit code never decides alone.
# Usage: production-stream-deploy.sh STATE CONFIG [SECRETS_FILE]
# Env: DEPLOY_TOKEN (Wrangler only), PRIOR_VERSION, JOB_DEADLINE, RUNNER_TEMP and the readback env.
set -euo pipefail
state="$1" config="$2" secrets="${3:-}"
deploy_token="$DEPLOY_TOKEN"
unset DEPLOY_TOKEN
[[ "$state" =~ ^(arm|off)$ && "$PRIOR_VERSION" =~ ^([0-9a-f-]{36}|absent)$ && "$JOB_DEADLINE" =~ ^[0-9]+$ ]]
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
if [[ "$PRIOR_VERSION" == absent ]]; then
  echo "::error::The first Stream $state was not confirmed. No prior version exists, and no API playback routes to it."
  exit 1
fi
if DEPLOY_TOKEN="$deploy_token" RECONCILE_INTERVAL="$interval" "$(dirname "$0")/production-restore-prior.sh" nntune-stream; then
  echo "::error::$state was not confirmed. The prior Stream version serves at 100% on three consecutive reads."
fi
exit 1
