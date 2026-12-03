#!/usr/bin/env bash
# Prove the production Kofra pairs before Stream is armed: the writer creates one synthetic object
# only if absent, a conflicting create is refused, and the read-only key reads back the same SHA-256.
# A wrong bucket, endpoint, region or key fails here instead of on every media range after arming.
# Env: KOFRA_S3_BUCKET/ENDPOINT/REGION, KOFRA_S3_{RW,RO}_{ACCESS_KEY_ID,SECRET_ACCESS_KEY}, DEPLOY_SHA, RUNNER_TEMP.
set -euo pipefail
bucket="$KOFRA_S3_BUCKET" endpoint="$KOFRA_S3_ENDPOINT" region="$KOFRA_S3_REGION"
writer_id="$KOFRA_S3_RW_ACCESS_KEY_ID" writer_key="$KOFRA_S3_RW_SECRET_ACCESS_KEY"
reader_id="$KOFRA_S3_RO_ACCESS_KEY_ID" reader_key="$KOFRA_S3_RO_SECRET_ACCESS_KEY"
unset KOFRA_S3_RW_ACCESS_KEY_ID KOFRA_S3_RW_SECRET_ACCESS_KEY KOFRA_S3_RO_ACCESS_KEY_ID KOFRA_S3_RO_SECRET_ACCESS_KEY
[[ "$bucket" == nntune-prod && "$endpoint" == https://s3.kofra.app && "$region" =~ ^(us-east-1|auto)$ ]]
[[ "$DEPLOY_SHA" =~ ^[0-9a-f]{40}$ && "$writer_id" != "$reader_id" && "$writer_key" != "$reader_key" ]]
for id in "$writer_id" "$reader_id"; do [[ "$id" =~ ^[A-Za-z0-9]{1,128}$ ]]; done
for secret in "$writer_key" "$reader_key"; do [[ "$secret" =~ ^[!-~]{1,256}$ ]]; done
umask 077
dir=$(mktemp -d "$RUNNER_TEMP/kofra-probe.XXXXXX")
trap 'rm -r -- "$dir"' EXIT
export AWS_CONFIG_FILE="$dir/config" AWS_MAX_ATTEMPTS=1 AWS_EC2_METADATA_DISABLED=true AWS_DEFAULT_REGION="$region" \
  AWS_REQUEST_CHECKSUM_CALCULATION=when_required AWS_RESPONSE_CHECKSUM_VALIDATION=when_required
printf '[default]\ns3 =\n    addressing_style = path\n' > "$AWS_CONFIG_FILE"
printf 'NNTune production Kofra proof %s/%s\n' "$DEPLOY_SHA" "${GITHUB_RUN_ID:-local}" > "$dir/original"
printf 'This conditional write must be refused.\n' > "$dir/conflict"
digest=$(sha256sum "$dir/original" | cut -d' ' -f1)
key=".nntune-launch-proof/${GITHUB_RUN_ID:-local}/$digest"
s3() { AWS_ACCESS_KEY_ID="$1" AWS_SECRET_ACCESS_KEY="$2" timeout 60 aws --no-cli-pager --endpoint-url "$endpoint" s3api "${@:3}"; }
s3 "$writer_id" "$writer_key" put-object --bucket "$bucket" --key "$key" --body "$dir/original" --if-none-match '*' \
  > /dev/null 2> "$dir/error" || { echo '::error::Production Kofra conditional create failed.'; exit 1; }
if s3 "$writer_id" "$writer_key" put-object --bucket "$bucket" --key "$key" --body "$dir/conflict" --if-none-match '*' \
  > /dev/null 2> "$dir/error" || ! grep -Fq '(PreconditionFailed)' "$dir/error"; then
  echo '::error::A conflicting production Kofra create must return PreconditionFailed.'
  exit 1
fi
s3 "$reader_id" "$reader_key" get-object --bucket "$bucket" --key "$key" "$dir/readback" > /dev/null 2> "$dir/error" \
  || { echo '::error::Production Kofra read-only readback failed.'; exit 1; }
[[ "$(sha256sum "$dir/readback" | cut -d' ' -f1)" == "$digest" ]] \
  || { echo '::error::Production Kofra read-only readback differs.'; exit 1; }
echo "Production Kofra create-once and read-only SHA-256 verified for \`$key\`."
