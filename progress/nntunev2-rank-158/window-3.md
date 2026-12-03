# Rank 158 Window 3

This is the protected staging rehearsal for the [v1 encrypted ingest API](../../docs/programmatic-ingest-contract.md). Start after Rank 155 Window 1 and Rank 157 Window 2 are closed, the ordinary staging configuration is restored, and the shared staging writer window has been handed over. Apply the [staging promotion checklist](../../docs/ops.md#staging-promotion-checklist) and record the Security, Applied Cryptography and QA acceptance required by [ADR 0015](../../docs/adr/0015-standard-s3-storage-boundary.md). Use synthetic audio and a dedicated staging principal. The arm is confined to `nntune-api-staging`. The legacy ingest queue's similarly named repository variable has a different purpose. Leave it unset.

## Admission before the arm

- Record the successful exact-source CI and two T0 reviews, the squash SHA and the reviewed protected-main candidate. Record the currently serving API deployment ID, version ID, build SHA, successful run URL and fresh health result. Confirm the ordinary staging configuration can be restored by the disarm below. Keep protected `main` stable through verification and disarm.
- Before a database restore, disarm and drain programmatic ingest. Confirm the
  route is off, then restore. Before rearming, replace the wrapping root and
  root-version ID with fresh values. Use the new version in the admitted policy
  so that restored reservations cannot reopen an older verification budget.
- Confirm two distinct cache-disabled Hyperdrive configurations route to `nntunev2_staging` as `nntune_ingest_session_auth` and `nntune_ingest_session_writer` respectively. Use dedicated logins with no membership in other roles and only staging CONNECT and schema USAGE at issuance. Apply the read-only [role preflight](../../docs/ops.md#private-trial-schema) to these roles on the verified staging database. Confirm both routed sessions use the recorded staging database OID and the exact login roles. Give the staging Environment these four configuration variables:

  | Variable | Value |
  | --- | --- |
  | `PROGRAMMATIC_INGEST_AUTH_DB_ID` | Verified authorization reader Hyperdrive ID |
  | `PROGRAMMATIC_INGEST_WRITER_DB_ID` | Verified upload writer Hyperdrive ID |
  | `PROGRAMMATIC_INGEST_S3_ORIGIN` | Canonical HTTPS origin of the qualified path-style S3 provider |
  | `PROGRAMMATIC_INGEST_S3_REGION` | Matching SigV4 region |

- Size each Hyperdrive pool below its login's connection limit. Create both configurations with an explicit `origin_connection_limit` and read it back. It must be strictly below the role's `CONNECTION LIMIT`, with at least one connection of headroom, because Hyperdrive's cap is soft and can overshoot by one. The default of 60 exhausted the 4-connection auth login in the first rehearsal and returned 503. The rehearsal passed with role limits of 6 and pools of 5. Production enforces the same rule from the [reviewed connection plan](../../ci/production-ingest-connection-plan.json). See [Hyperdrive bindings](../../docs/ops.md#hyperdrive-bindings).
- Use the isolated staging bucket `nntunev2-programmatic-ingest-staging` at that origin. Record the provider qualification for TLS, versioning, SHA-256 UploadPart and ListParts, composite completion and HEAD, version-pinned GET and sidecar PUT, and lifecycle removal of incomplete multipart uploads. Verify private access, separate from R2 and the Window 1 fixture bucket. Restrict the API's S3 credential to the session media and sidecar prefixes, with no object deletion authority. Keep any custodial cleanup credential separate.
- Install the overlay with the [protected staging apply procedure](../../docs/ops.md#staging-migrations). This is additive and outside the app migration ledger. The two session tables and [exact API grants](../../scripts/programmatic_ingest_grants.sql) are applied together, with the overlay digest in the run summary. Record the schema approval and read back the two new relations and grants. Confirm the reader has no write access and the writer has no native credential, catalogue publishing or erasure role. Fail closed if an existing overlay receipt differs.
  Supply the verified isolated branch migrator URL to the staging Environment as
  `PLANETSCALE_PROGRAMMATIC_INGEST_MIGRATOR_URL_STAGING`. The overlay checks the
  isolated database OID in its transaction before applying grants or DDL.

  ```bash
  repo=TogetherWeOwn/nntunev2
  sha=$(gh api "repos/$repo/git/ref/heads/main" --jq '.object.sha')
  gh workflow run migrations-staging-apply.yml -R "$repo" --ref main \
    -f ref="$sha" -f file=programmatic-ingest -f mode=single \
    -f applied_by="$RANK158_OPERATOR" -f board_approval="$RANK158_DDL_APPROVAL"
  ```

  Require the summary `Programmatic ingest schema installed` (or `already installed` with the same digest). Use the admitted switch only after the staging roles, schema and provider are verified.
- Create an isolated environment and library namespace for the synthetic user's ID. Mint a short-lived native credential via the fresh staging login and `POST /v1/credentials`, with `{"label":"Rank 158 Window 3","scopes":["ingest:submit"],"ttl_secs":3600}`. Put the one-time bearer in the authorized secret store. Take the credential ID and HMAC from the stored credential row using the authorized staging reader. The policy contains one credential entry, the environment and library UUIDs, and the provider configuration and root-version UUIDs. Set the Worker secrets through the approved custody procedure while the route is disarmed:

  | Worker secret | Required content |
  | --- | --- |
  | `PROGRAMMATIC_INGEST_DATABASE_OID` | Verified staging database OID as positive decimal text |
  | `PROGRAMMATIC_INGEST_POLICY` | JSON object with `environment`, `library`, `configuration`, `root_version` and `credentials: [{id, hmac_sha256}]` |
  | `PROGRAMMATIC_INGEST_MEDIA_ROOT` | Fresh 32-byte KEK as 64 lowercase hex characters |
  | `PROGRAMMATIC_INGEST_S3_ACCESS_KEY_ID`, `PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY` | Dedicated staging S3 credential pair |
  | `NATIVE_REST_PEPPER_BASE64`, `NATIVE_REST_PEPPER_VERSION` | Existing staging credential pepper and matching version |

  Use canonical lowercase UUIDv4s and the exact stored lowercase HMAC. Keep the existing pepper and dedicated KEK private. Remove shell tracing and keep the API and S3 request bodies, headers and URLs out of logs. Provide `RANK158_BEARER`, `RANK158_LIBRARY`, `RANK158_S3_ORIGIN` and optional `CF_ACCESS_CLIENT_ID` and `CF_ACCESS_CLIENT_SECRET` to the verifier via the approved secret environment. The Access pair goes to the staging API only.

## Arm and verify

Run from the reviewed checkout. The same deployment workflow supplies both states. `arm` supplies `INGEST_STAGING_ENABLED=true` to the generated API Worker config. The ordinary push path and `disarm` omit it.

```bash
set -euo pipefail
repo=TogetherWeOwn/nntunev2
sha=$(gh api "repos/$repo/git/ref/heads/main" --jq '.object.sha')
test "$sha" = "$RANK158_APPROVED_MAIN_SHA"
RANK158_API_SHA="$RANK158_PRIOR_API_SHA" node scripts/programmatic_ingest_smoke.cjs off
gh workflow run deploy.yml -R "$repo" --ref main \
  -f programmatic_ingest_mode=arm -f programmatic_ingest_ref="$sha"
gh run list -R "$repo" -w deploy.yml --event workflow_dispatch --commit "$sha" --limit 5
```

The pre-arm probe prints health at the prior API SHA and `404 not_found`. Identify the fresh attempt-one arm run by its dispatch and time. Wait for `staging-api` success, including the executed Hyperdrive cache and migration schema steps, `deployed=true`, the candidate source SHA and matched provider identity. The web, Stream, MB and ingest deploy jobs are skipped for this dispatch.

Set `RANK158_VERSION_ID` to the version ID in that matched receipt. Load `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_WORKERS_READ_TOKEN` from approved custody before running this read-only binding check.

```bash
read_rank158_bindings() {
  PYTHONPATH=.github/scripts python3 -B - "$1" "$sha" "$RANK158_VERSION_ID" <<'PY'
import os
import re
import sys
import staging_api_identity as identity

mode, sha, version = sys.argv[1:]
account = os.environ["CLOUDFLARE_ACCOUNT_ID"]
assert re.fullmatch(r"[0-9a-f]{32}", account) and identity.valid(identity.UUID, version)
path = f"/client/v4/accounts/{account}/workers/scripts/{identity.SCRIPT}"
token = os.environ["CLOUDFLARE_WORKERS_READ_TOKEN"]
deployment = identity.current_deployment(identity.provider_result(path + "/deployments", token), version)
bindings = identity.verify_build(identity.provider_result(path + "/versions/" + version, token), version, sha)
flag = "INGEST_STAGING_ENABLED"
names = ("PROGRAMMATIC_INGEST_AUTH_DB", "PROGRAMMATIC_INGEST_WRITER_DB")
if mode == "arm":
    assert bindings[flag]["type"] == "plain_text" and bindings[flag]["text"] == "true"
    assert all(bindings[name]["type"] == "hyperdrive" for name in names)
else:
    assert mode == "disarm" and all(name not in bindings for name in (flag, *names))
assert identity.current_deployment(identity.provider_result(path + "/deployments", token), version) == deployment
print(f"Bindings matched {mode} for deployment {deployment} and version {version}")
PY
}
read_rank158_bindings arm
RANK158_API_SHA="$sha" node scripts/programmatic_ingest_smoke.cjs verify
```

Expect one health record with the exact SHA, a `201 active` record, one successful ciphertext part PUT, `200 completed` after readback with matching completion replay and GET, and `200 aborted` after repeated abort and GET on a second session. The script also requires anonymous create to return `401 unauthenticated` and matching create replay to return status without the FileKey. The shipped smoke uses the checked-in tone once per isolated library. If the result is uncertain, use its reported session ID to resolve status and reconcile its object before running against a fresh namespace. A timed-out or failed check is a rollback trigger.

## Rollback and evidence

On any failed check, or at the end of rehearsal, dispatch disarm. Use the same admitted SHA while it is protected main. If protected main moved, obtain a fresh reviewed disarm pin on current main and confirm existing push deployment status before dispatch. Keep the lock handoff until off is verified.

```bash
gh workflow run deploy.yml -R "$repo" --ref main \
  -f programmatic_ingest_mode=disarm -f programmatic_ingest_ref="$sha"
gh run list -R "$repo" -w deploy.yml --event workflow_dispatch --commit "$sha" --limit 5
# After staging-api succeeds, set RANK158_VERSION_ID to its matched version:
read_rank158_bindings disarm
RANK158_API_SHA="$sha" node scripts/programmatic_ingest_smoke.cjs off
```

Require health at the disarmed build and `404 not_found`. Read back the provider version with the ingest arm and both programmatic DB bindings absent. If the disarm deployment fails, keep the window and follow the existing [staging rollback procedure](../../docs/ops.md#staging-promotion-checklist) using the prior known-good API version and its allowlisted compatibility evidence. A failed disarm or failed readback leaves the window open.

With the API disarmed, revoke the short-lived fixture bearer via the fresh staging login and `DELETE /v1/credentials/{id}`. Allow already-issued URLs to expire before custodial reconciliation. Confirm the aborted session has a `terminal_reconcile` intent, a completed session has its version-pinned inventory, and incomplete uploads are covered by the bucket lifecycle. Any object retirement is handled separately by approved, version-specific synthetic cleanup. Preserve the database overlay and durable session rows across the flag rollback.

Disarm leaves the Worker secrets in custody. Revoke the temporary S3 credential when reconciliation no longer needs it. Retain the KEK under its existing root version while retained envelopes depend on it.

Record the Window 1 and 2 closure receipts, review/CI and schema apply URLs, prior/armed/disarmed Worker version and deployment IDs with exact build SHAs, provider and grant preflight verdicts, sanitized smoke output, and cleanup or reconciliation disposition. Record checks and identity metadata only. Keep credentials, DB OIDs, hashes, upload URLs, object keys and raw responses in their respective custody systems.
