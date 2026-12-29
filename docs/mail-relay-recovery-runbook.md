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
The records hold the owner's address. The shell deletes them when it exits or the terminal closes. It saves no command history and forgets the credentials when it exits.

```sh
{
  if [[ -n "${relay_dir:-}" ]]; then
    echo "The recovery shell is already set up"
  elif relay_dir=$(umask 077 && mktemp -d); then
    trap 'rm -rf -- "$relay_dir" && echo "Relay records deleted"' EXIT
    trap 'trap "" HUP; rm -rf -- "$relay_dir"; exit 1' HUP TERM
    set +o history
    unset HISTFILE CLOUDFLARE_ACCOUNT_ID CLOUDFLARE_API_TOKEN MAIL_RELAY_BEARER MAIL_RELAY_BEARERLESS
    set -o pipefail
    umask 077
    relay_read() {
      rm -f -- "${relay_dir:?}/$1"
      if [[ -z "${CLOUDFLARE_ACCOUNT_ID:-}" || -z "${CLOUDFLARE_API_TOKEN:-}" ]]; then
        echo "Enter the Cloudflare credentials first"
        return 1
      fi
      python3 -I ci/production_mail_relay.py snapshot "$relay_dir/$1" | grep -v '^::add-mask::'
    }
    echo "Relay records: $relay_dir"
  else
    echo "No record directory. Do not continue."
  fi
}
```

A second paste changes nothing. From here on, when this runbook tells you to stop, run `exit` first and check that it prints `Relay records deleted`.
If the computer loses power or something kills the shell, delete the printed directory yourself.

### Enter the Cloudflare credentials

You need the account ID and an API token that has Workers Scripts Read. GitHub does not show the values of the `production` secrets. If you do not hold a token, stop and ask the owner.

Paste the block, then paste each value at its prompt. The prompts do not show what you enter.

```sh
{
  unset CLOUDFLARE_ACCOUNT_ID CLOUDFLARE_API_TOKEN
  read -rsp "Cloudflare account ID: " CLOUDFLARE_ACCOUNT_ID; echo
  read -rsp "Cloudflare API token: " CLOUDFLARE_API_TOKEN; echo
  if [[ "$CLOUDFLARE_ACCOUNT_ID" =~ ^[0-9a-f]{32}$ && "$CLOUDFLARE_API_TOKEN" =~ ^[A-Za-z0-9_.-]+$ ]]; then
    export CLOUDFLARE_ACCOUNT_ID CLOUDFLARE_API_TOKEN
    echo "Cloudflare credentials entered"
  else
    unset CLOUDFLARE_ACCOUNT_ID CLOUDFLARE_API_TOKEN
    echo "The account ID or the token is missing or malformed. Run this block again."
    false
  fi
}
```

### Read the relay as often as you need

This command deletes the last record first, so a failed read leaves none. It keeps the owner's address off the screen.

```sh
relay_read live.json
```

| Result | Next step |
|---|---|
| The old version serves | The restore worked. Do step 3, then step 5. |
| Another version serves the failed build | Cloudflare accepted the release. Do step 3. |
| Another version serves any other build | Someone else released the relay. Stop and ask the owner. |
| `Enter the Cloudflare credentials first`, or refused with HTTP 400, 401 or 403 | The problem is your credentials, not the relay. Enter them again, then read again. If Cloudflare still refuses them, stop and ask the owner. |
| Refused with HTTP 404, or `The relay has no deployment` | A wrong account ID can also cause HTTP 404. Enter the credentials again, then read again. If the result is the same, see [No earlier version](#no-earlier-version). |
| Refused with another HTTP error, a malformed answer, or `could not be reached` | You learned nothing about the relay. Read again later. |
| Refused for any other reason, such as the bindings, split traffic, the telemetry or the exposure | The command did not identify the serving build. It may be an unrelated release. Stop and ask the owner to investigate. Do not restore. |

Do not do step 3 or 4 without a successful read.

## 3. Check that the serving version answers

### Choose one mode

Each mode clears the other. To switch, read the relay again, then run the block for the other mode. Neither mode sends mail.

Use the authenticated check if you hold the relay's bearer. Paste the block, then paste the bearer at the prompt.

```sh
{
  unset MAIL_RELAY_BEARER MAIL_RELAY_BEARERLESS
  read -rsp "Relay bearer: " MAIL_RELAY_BEARER; echo
  if [[ "$MAIL_RELAY_BEARER" =~ ^[0-9a-f]{64}$ ]]; then
    export MAIL_RELAY_BEARER
    echo "Mode: authenticated"
  else
    unset MAIL_RELAY_BEARER
    echo "The bearer is missing or malformed. Run this block again."
    false
  fi
}
```

Use the bearerless check only if you do not hold the bearer. It proves that the relay refuses strangers. It does not prove the build or the mail binding.

```sh
{
  unset MAIL_RELAY_BEARER
  export MAIL_RELAY_BEARERLESS=true
  echo "Mode: bearerless"
}
```

### Run the check

```sh
if [[ -s "${relay_dir:-}/live.json" && -n "${MAIL_RELAY_BEARER:-}${MAIL_RELAY_BEARERLESS:-}" ]]; then
  python3 -I ci/production_mail_relay.py probe-before "$relay_dir/live.json"
else
  echo "Read the relay and choose a mode first"
  false
fi
```

| Result | The old version serves | The failed build serves |
|---|---|---|
| `The live relay answers 401, 204 and 403` | Go to step 5. | The build is good. Keep it and go to step 5. |
| `BEARERLESS RUN` | Go to step 5. | The check cannot tell whether the build works. Get the bearer and use the authenticated check. If you cannot, stop and ask the owner. Do not restore. |
| `Read the relay and choose a mode first` | Do what it says. | Do what it says. |
| `PRODUCTION_MAIL_RELAY_BEARER is empty` or `The relay refuses the repository bearer` | The problem may be your bearer. Enter it again, then check again. If the relay still refuses it, stop and ask the owner. | Do the same. Do not restore. |
| `could not be reached` or `malformed` | You learned nothing about the relay. Check again later. | Do the same. Do not restore. |
| `The relay answered` other statuses, or `does not serve the expected build` | Check again. If the result is the same, stop and ask the owner. Another restore would put back the same version. | Check again. If the result is the same, do step 4. |

If three statuses appear and the second is 401, the relay refused your bearer. Treat that as a bearer problem, not as a failed build.

## 4. Put the old version back

Do this step only when step 3 sent you here. A missing, malformed or refused credential is never a reason to restore.

This step changes production. Show the owner the result of step 3 and get their approval first.

Do not restore a version from before a change to `MAIL_RELAY_BEARER` or `MAIL_RELAY_RECIPIENT`. A version keeps the secrets it was published with. Ask the owner instead.

1. Replace the API token with one that has Workers Scripts Read and Write. Paste the block, then paste the token at the prompt. The account ID stays.

   ```sh
   {
     unset CLOUDFLARE_API_TOKEN
     read -rsp "Cloudflare API token with write access: " CLOUDFLARE_API_TOKEN; echo
     if [[ "$CLOUDFLARE_API_TOKEN" =~ ^[A-Za-z0-9_.-]+$ ]]; then
       export CLOUDFLARE_API_TOKEN
       echo "Write token entered"
     else
       unset CLOUDFLARE_API_TOKEN
       echo "The token is missing or malformed. Run this block again."
       false
     fi
   }
   ```

2. Write the restore record. Paste the block, then enter the values from step 1 of this runbook and the owner's mail destination.

   ```sh
   {
     rm -f -- "${relay_dir:?}/old.json"
     read -rp "Old version: " OLD_VERSION
     read -rp "Old build: " OLD_BUILD
     read -rp "Failed build: " FAILED_BUILD
     read -rsp "Owner's mail destination: " RELAY_DESTINATION; echo
     if [[ "$OLD_VERSION" =~ ^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$ && "$OLD_BUILD" =~ ^[0-9a-f]{40}$ &&
           "$FAILED_BUILD" =~ ^[0-9a-f]{40}$ && "$RELAY_DESTINATION" =~ ^[^[:space:]@]+@[^[:space:]@]+$ ]]; then
       export OLD_VERSION OLD_BUILD FAILED_BUILD RELAY_DESTINATION
       jq -n '{version_id: env.OLD_VERSION, bindings: [
         {name: "BUILD_SHA", type: "plain_text", text: env.OLD_BUILD},
         {name: "EMAIL", type: "send_email", destination_address: env.RELAY_DESTINATION},
         {name: "MAIL_RELAY_BEARER", type: "secret_text"},
         {name: "MAIL_RELAY_RECIPIENT", type: "secret_text"}]}' > "$relay_dir/old.json" &&
         echo "Restore record written"
     else
       echo "A value is missing or malformed. Run this block again."
       false
     fi
   }
   ```

3. Check again that no later `deploy-production-mail` run exists, not even a queued one. If one exists, stop and ask the owner.
4. Restore the version. This block reads the relay again. It restores only if the deployment from step 2 still serves the failed build.

   ```sh
   if [[ -s "${relay_dir:-}/live.json" && -s "${relay_dir:-}/old.json" ]]; then
     relay_read now.json &&
       jq -n --slurpfile seen "$relay_dir/live.json" --slurpfile now "$relay_dir/now.json" '
         def build: .bindings[] | select(.name == "BUILD_SHA").text;
         if $seen[0].deployment_id == $now[0].deployment_id and ($now[0] | build) == env.FAILED_BUILD
         then "No other release since step 2" else error("The serving release is not the one from step 2") end' &&
       python3 -I ci/production_mail_relay.py rollback "$relay_dir/old.json"
   else
     echo "Read the relay and write the restore record first"
     false
   fi
   ```

5. If the block printed `The serving release is not the one from step 2`, stop and ask the owner.
6. After any other result, do not run the block again yet. An error does not show whether Cloudflare accepted the restore. If the block printed `Cloudflare refused` with HTTP 400, 401 or 403, first enter a correct token with the block in item 1.
7. Read the relay again as in step 2, then do step 3. If the old version serves and passes, the restore worked. Go to step 5.
8. Consider a second restore only if the failed build still serves and step 3 sends you here again. Get the owner's approval again, then do items 3 and 4.

Stop and ask the owner if Cloudflare refuses your credentials again after you correct them, or if the old version does not serve after a second restore.

The check and the restore are separate requests, so a release that starts between them can still be overwritten. The hold from step 1 covers that gap.

## 5. Finish

1. Run `exit` to leave the recovery shell. Check that it prints `Relay records deleted`.
2. If the relay code caused the failure, revert it in a pull request. The merge starts a new run, because it changes `ci/production-mail/`.
3. If something else caused the failure, fix it. Then dispatch `deploy-production-mail` on `main`.
4. Confirm that the new run is green. A green run is the only full proof of a release. Then end the hold from step 1.

Restore the old version before you merge the revert. The workflow checks the serving relay before it deploys, so a broken build blocks its own fix.

## No earlier version

The workflow can only replace a relay that already serves. With no relay, or with a relay that has no deployment, it refuses in the **Record the serving relay** step and publishes nothing.

If the first version of a relay is live but fails step 3, there is no version to restore. No supported command creates, disables or replaces that relay. Leave it as it is and ask the owner.
