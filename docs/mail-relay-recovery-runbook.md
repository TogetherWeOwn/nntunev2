# Recover the mail relay after a failed release

Use this runbook when a [`deploy-production-mail`](../.github/workflows/deploy-production-mail.yml) run fails or disappears after its deploy step starts.
[Launch telemetry](runbook-observability.md#launch-telemetry) describes what a normal run checks.

The workflow never turns the relay off. Until you finish, the relay may serve a build that no run has proven.

Do not dispatch or re-run the workflow first. A new run records whichever version serves now, so it would restore the unproven build if it failed.

## 1. Read the failed run

1. Open the run and wait until it ends. Confirm that no other `deploy-production-mail` run is queued or in progress.
2. In the **Record the serving relay** step, find `Live relay version <version> serves build <commit>`. Copy both values. They are the old version and the old build.
3. Note the commit that the run released.
4. Use the steps below to decide what happened.

| What the run shows | What it means |
|---|---|
| **Deploy the relay** was skipped | The run published nothing. Fix the reported cause. You do not need the rest of this runbook. |
| **Restore the previous relay version** printed `Restored relay version <old version>` | Cloudflare serves the old version again. Do steps 2 and 5. |
| The restore step failed | The old version may or may not serve. Cloudflare can accept the restore before the step loses its reply. Do step 2. |
| The run stopped after the deploy started, and no restore step finished | The new build may serve. Do step 2. |

The deploy step prints `Mail relay deploy failed; the previous version is restored` before the restore starts. That line does not prove a restore.

If the log no longer shows the old version, stop and ask the owner. Do not guess a version.

## 2. Read the serving version

You need an operator shell at the root of an up-to-date `main` checkout. Set `CLOUDFLARE_ACCOUNT_ID` and a `CLOUDFLARE_API_TOKEN` that has Workers Scripts Read.
GitHub does not show the values of the `production` secrets. If you do not hold a token, stop and ask the owner.

The runner's record is gone, so make a new one. The filter keeps the owner's address off the screen.

```sh
set -o pipefail
umask 077
relay_dir=$(mktemp -d)
python3 -I ci/production_mail_relay.py snapshot "$relay_dir/live.json" | grep -v '^::add-mask::'
```

| Result | Next step |
|---|---|
| The old version serves | The restore worked. Do step 3, then step 5. |
| Another version serves the failed run's commit | Cloudflare accepted the release. Do step 3. |
| Another version serves any other commit | Someone else released the relay. Stop and ask the owner. |
| Refused because of the bindings, or because the relay is not on one version at 100% | Do step 4. |
| Refused because of the telemetry, the exposure or a setting that a redeploy would reset | Stop and ask the owner. A restore changes the serving version, not these settings. |
| Refused with HTTP 404, or `The relay has no deployment` | See [No earlier version](#no-earlier-version). |
| Refused with another HTTP error, a malformed answer, or `could not be reached` | You learned nothing about the relay. Run the command again later. |

## 3. Check that the serving version answers

Set `MAIL_RELAY_BEARER` to the relay's bearer. The check sends no mail.

```sh
python3 -I ci/production_mail_relay.py probe-before "$relay_dir/live.json"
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

1. Set `OLD_VERSION` and `OLD_BUILD` to the values from step 1. Set `RELAY_DESTINATION` to the owner's mail destination. `read -rs RELAY_DESTINATION` keeps the address out of the shell history.
2. Write the restore record.

   ```sh
   export OLD_VERSION OLD_BUILD RELAY_DESTINATION
   jq -n '{version_id: env.OLD_VERSION, bindings: [
     {name: "BUILD_SHA", type: "plain_text", text: env.OLD_BUILD},
     {name: "EMAIL", type: "send_email", destination_address: env.RELAY_DESTINATION},
     {name: "MAIL_RELAY_BEARER", type: "secret_text"},
     {name: "MAIL_RELAY_RECIPIENT", type: "secret_text"}]}' > "$relay_dir/old.json"
   ```

3. Restore the version.

   ```sh
   python3 -I ci/production_mail_relay.py rollback "$relay_dir/old.json"
   ```

4. Do steps 2 and 3 again, whatever the command printed. A refusal can follow a restore that Cloudflare accepted.

You can repeat the restore safely, because it always names the same version. If the old version still does not serve after a second restore, stop and ask the owner.

## 5. Finish

1. Delete the records, which hold the owner's address.

   ```sh
   rm -r "$relay_dir"
   ```

2. If the relay code caused the failure, revert it in a pull request. The merge starts a new run, because it changes `ci/production-mail/`.
3. If something else caused the failure, fix it. Then dispatch `deploy-production-mail` on `main`.
4. Confirm that the new run is green. A green run is the only full proof of a release.

Restore the old version before you merge the revert. The workflow checks the serving relay before it deploys, so a broken build blocks its own fix.

## No earlier version

The workflow can only replace a relay that already serves. With no relay, or with a relay that has no deployment, it refuses in the **Record the serving relay** step and publishes nothing.

If the first version of a relay is live but fails step 3, there is no version to restore. No supported command creates, disables or replaces that relay. Leave it as it is and ask the owner.
