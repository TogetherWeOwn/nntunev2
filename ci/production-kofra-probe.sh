#!/usr/bin/env bash
# Prove the production Kofra pairs before an arm deploys them. The writer conditionally creates the one fixed
# probe object (create-once, so runs never add another), and a conflicting create must be refused. With playback
# armed, the read-only pair must read it back with its fixed SHA-256. A wrong bucket, endpoint, region or key
# fails here, before activation. Env: KOFRA_S3_*, PRIVATE_PLAYBACK_PRODUCTION_ENABLED, RUNNER_TEMP.
set -euo pipefail
bucket="$KOFRA_S3_BUCKET" endpoint="$KOFRA_S3_ENDPOINT" region="$KOFRA_S3_REGION"
writer_id="$KOFRA_S3_RW_ACCESS_KEY_ID" writer_key="$KOFRA_S3_RW_SECRET_ACCESS_KEY"
reader_id="${KOFRA_S3_RO_ACCESS_KEY_ID:-}" reader_key="${KOFRA_S3_RO_SECRET_ACCESS_KEY:-}"
unset KOFRA_S3_RW_ACCESS_KEY_ID KOFRA_S3_RW_SECRET_ACCESS_KEY KOFRA_S3_RO_ACCESS_KEY_ID KOFRA_S3_RO_SECRET_ACCESS_KEY
[[ "$bucket" == nntune-prod && "$endpoint" == https://s3.kofra.app && "$region" =~ ^(us-east-1|auto)$ ]]
read_back=false
if [[ "${PRIVATE_PLAYBACK_PRODUCTION_ENABLED:-}" == true ]]; then read_back=true; fi
pairs=("$writer_id:$writer_key")
if [[ "$read_back" == true ]]; then
  [[ "$writer_id" != "$reader_id" && "$writer_key" != "$reader_key" ]]
  pairs+=("$reader_id:$reader_key")
fi
for pair in "${pairs[@]}"; do [[ "$pair" =~ ^[A-Za-z0-9]{1,128}:[!-~]{1,256}$ ]]; done
umask 077
dir=$(mktemp -d "$RUNNER_TEMP/kofra-probe.XXXXXX")
trap 'rm -r -- "$dir"' EXIT
export AWS_CONFIG_FILE="$dir/config" AWS_MAX_ATTEMPTS=1 AWS_EC2_METADATA_DISABLED=true AWS_DEFAULT_REGION="$region" \
  AWS_REQUEST_CHECKSUM_CALCULATION=when_required AWS_RESPONSE_CHECKSUM_VALIDATION=when_required
printf '[default]\ns3 =\n    addressing_style = path\n' > "$AWS_CONFIG_FILE"
printf 'NNTune production Kofra probe v1. Retained; never holds member data.\n' > "$dir/original"
printf 'This conditional write must be refused.\n' > "$dir/conflict"
digest=$(sha256sum "$dir/original" | cut -d' ' -f1)
key=.nntune-launch-proof/kofra-probe-v1
s3() { AWS_ACCESS_KEY_ID="$1" AWS_SECRET_ACCESS_KEY="$2" timeout 60 aws --no-cli-pager --endpoint-url "$endpoint" s3api "${@:3}"; }
create() { s3 "$writer_id" "$writer_key" put-object --bucket "$bucket" --key "$key" --body "$1" --if-none-match '*'; }
# The first run creates the object; every later run must be refused because it already exists.
if ! create "$dir/original" > /dev/null 2> "$dir/error" && ! grep -Fq '(PreconditionFailed)' "$dir/error"; then
  echo '::error::The production Kofra writer could not create or find the probe object.'
  exit 1
fi
if create "$dir/conflict" > /dev/null 2> "$dir/error" || ! grep -Fq '(PreconditionFailed)' "$dir/error"; then
  echo '::error::A conflicting production Kofra create must return PreconditionFailed.'
  exit 1
fi
if [[ "$read_back" == true ]]; then
  s3 "$reader_id" "$reader_key" get-object --bucket "$bucket" --key "$key" "$dir/readback" > /dev/null 2> "$dir/error" \
    || { echo '::error::Production Kofra read-only readback failed.'; exit 1; }
  [[ "$(sha256sum "$dir/readback" | cut -d' ' -f1)" == "$digest" ]] \
    || { echo '::error::Production Kofra read-only readback differs.'; exit 1; }
fi
echo "Production Kofra writer create-once verified for \`$key\`; read-only SHA-256 readback: $read_back."
