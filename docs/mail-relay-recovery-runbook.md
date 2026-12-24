# Recover the mail relay after a failed release

Use this runbook when a [`deploy-production-mail`](../.github/workflows/deploy-production-mail.yml) run fails or disappears after its deploy step starts.
[Launch telemetry](runbook-observability.md#launch-telemetry) describes what a normal run checks.

The workflow never turns the relay off. Until you finish, the relay may serve a build that no run has proven.

Do not dispatch or re-run the workflow first. A new run records whichever version serves now, so it would restore the unproven build if it failed.

## 1. Read the failed run

1. Open the run and wait until it ends. Confirm that no later `deploy-production-mail` run exists. Ask the team to hold relay merges and dispatches until you finish.
2. In the **Record the serving relay** step, find `Live relay version <version> serves build <commit>`. Copy both values. They are the old version and the old build.
3. Copy the full commit that the run released. It is the failed build.
4. Use the steps below to decide what happened.

| What the run shows | What it means |
|---|---|
| **Deploy the relay** was skipped | The run published nothing. Fix the reported cause. You do not need the rest of this runbook. |
| **Restore the previous relay version** printed `Restored relay version <old version>` | Cloudflare serves the old version again. Do step 2 to confirm. |
| The restore step failed | The old version may or may not serve. Cloudflare can accept the restore before the step loses its reply. Do step 2. |
| The run stopped after the deploy started, and no restore step finished | The new build may serve. Do step 2. |

The deploy step prints `Mail relay deploy failed; the previous version is restored` before the restore starts. That line does not prove a restore.

If the log no longer shows the old version, stop and ask the owner. Do not guess a version.

## 2. Read the serving version

### Open a recovery shell once

Go to the root of an up-to-date `main` checkout. Run `bash` to open a dedicated shell, then use that shell for every command below.
The records hold the owner's address. The shell deletes them when it exits or the terminal closes.

```sh
[ -z "${relay_dir:-}" ] || exit 1
set -o pipefail
umask 077
relay_dir=$(mktemp -d) || exit 1
trap 'rm -rf -- "$relay_dir" && echo "Relay records deleted"' EXIT
trap 'trap "" HUP; rm -rf -- "$relay_dir"; exit 1' HUP TERM
echo "Relay records: $relay_dir"
```

Run this block once. A second run closes the shell and deletes its records. From here on, when this runbook tells you to stop, run `exit` first and check that it prints `Relay records deleted`.
If the computer loses power or something kills the shell, delete the printed directory yourself.

In the same shell, set `CLOUDFLARE_ACCOUNT_ID` and a `CLOUDFLARE_API_TOKEN` that has Workers Scripts Read.
GitHub does not show the values of the `production` secrets. If you do not hold a token, stop and ask the owner.

### Read the relay as often as you need

This block deletes the last record first, so a failed read leaves none. The filter keeps the owner's address off the screen.

```sh
rm -f -- "${relay_dir:?}/live.json"
python3 -I ci/production_mail_relay.py snapshot "${relay_dir:?}/live.json" | grep -v '^::add-mask::'
```

| Result | Next step |
|---|---|
| The old version serves | The restore worked. Do step 3, then step 5. |
| Another version serves the failed build | Cloudflare accepted the release. Do step 3. |
| Another version serves any other build | Someone else released the relay. Stop and ask the owner. |
| Refused with HTTP 404, or `The relay has no deployment` | See [No earlier version](#no-earlier-version). |
| Refused with another HTTP error, a malformed answer, or `could not be reached` | You learned nothing about the relay. Run this block again later. Do not do step 3 or 4 without a successful read. |
| Refused for any other reason, such as the bindings, split traffic, the telemetry or the exposure | The command did not identify the serving build. It may be an unrelated release. Stop and ask the owner to investigate. Do not restore. |

## 3. Check that the serving version answers

Set `MAIL_RELAY_BEARER` to the relay's bearer. The check sends no mail.

```sh
python3 -I ci/production_mail_relay.py probe-before "${relay_dir:?}/live.json"
```

If you do not have the bearer, set `MAIL_RELAY_BEARERLESS=true` and leave `MAIL_RELAY_BEARER` unset. That check proves only that the relay refuses strangers.
It does not prove the build or the mail binding.

- If the old version passes, go to step 5.
- If the old version fails, stop and ask the owner. Another restore would put back the same version.
- If the new build passes with the bearer, keep it and go to step 5.
- If the new build fails, or you checked it without the bearer, do step 4.

## 4. Put the old version back

This step changes production. Get the owner's approval first. Set `CLOUDFLARE_API_TOKEN` to a token that has Workers Scripts Write.

Do not restore a version from before a change to `MAIL_RELAY_BEARER` or `MAIL_RELAY_RECIPIENT`. A version keeps the secrets it was published with. Ask the owner instead.

1. Set `OLD_VERSION`, `OLD_BUILD` and `FAILED_BUILD` to the values from step 1. Set `RELAY_DESTINATION` to the owner's mail destination. `read -rs RELAY_DESTINATION` keeps the address out of the shell history.
2. Write the restore record.

   ```sh
   export OLD_VERSION OLD_BUILD FAILED_BUILD RELAY_DESTINATION
   jq -n '{version_id: env.OLD_VERSION, bindings: [
     {name: "BUILD_SHA", type: "plain_text", text: env.OLD_BUILD},
     {name: "EMAIL", type: "send_email", destination_address: env.RELAY_DESTINATION},
     {name: "MAIL_RELAY_BEARER", type: "secret_text"},
     {name: "MAIL_RELAY_RECIPIENT", type: "secret_text"}]}' > "${relay_dir:?}/old.json"
   ```

3. Check again that no later `deploy-production-mail` run exists, not even a queued one. If one exists, stop and ask the owner.
4. Restore the version. This block reads the relay again. It restores only if the deployment from step 2 still serves the failed build.

   ```sh
   rm -f -- "${relay_dir:?}/now.json"
   python3 -I ci/production_mail_relay.py snapshot "${relay_dir:?}/now.json" | grep -v '^::add-mask::' &&
     jq -n --slurpfile seen "$relay_dir/live.json" --slurpfile now "$relay_dir/now.json" '
       def build: .bindings[] | select(.name == "BUILD_SHA").text;
       if $seen[0].deployment_id == $now[0].deployment_id and ($now[0] | build) == env.FAILED_BUILD
       then "No other release since step 2" else error("The serving release is not the one from step 2") end' &&
     python3 -I ci/production_mail_relay.py rollback "$relay_dir/old.json"
   ```

5. If the block printed `The serving release is not the one from step 2`, stop and ask the owner.
6. Otherwise, read the relay again with the second block in step 2, then do step 3. Do this whatever the restore printed. A refusal can follow a restore that Cloudflare accepted.

The check and the restore are separate requests, so a release that starts between them can still be overwritten. The hold from step 1 covers that gap.

The block can run again while the failed build still serves, because it always restores the same version. If the old version still does not serve after a second restore, stop and ask the owner.

## 5. Finish

1. Run `exit` to leave the recovery shell. Check that it prints `Relay records deleted`.
2. If the relay code caused the failure, revert it in a pull request. The merge starts a new run, because it changes `ci/production-mail/`.
3. If something else caused the failure, fix it. Then dispatch `deploy-production-mail` on `main`.
4. Confirm that the new run is green. A green run is the only full proof of a release. Then end the hold from step 1.

Restore the old version before you merge the revert. The workflow checks the serving relay before it deploys, so a broken build blocks its own fix.

## No earlier version

The workflow can only replace a relay that already serves. With no relay, or with a relay that has no deployment, it refuses in the **Record the serving relay** step and publishes nothing.

If the first version of a relay is live but fails step 3, there is no version to restore. No supported command creates, disables or replaces that relay. Leave it as it is and ask the owner.
