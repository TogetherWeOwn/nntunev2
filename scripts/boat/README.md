# Boat kit

These scripts run the API's PostgreSQL tests and compare builds of `apps/web` on [Boat](https://docs.boat.dev) sandboxes. `bx` and `replay.sh` run on your computer. The others run in the sandbox.

Create a sandbox and give its id to every `bx` command:

```sh
box=$(boat new --no-env --ttl 7200 --json | jq -r 'select(.event=="ready") | .id')
bx=scripts/boat/bx
$bx $box sh 'git clone -q --filter=blob:none https://github.com/TogetherWeOwn/nntunev2.git nn'
```

Run a PostgreSQL test. The first build takes a few minutes:

```sh
$bx $box bg pg 'bash nn/scripts/boat/setup.sh && DB=nntune_ci nn/scripts/boat/box-test.sh nn test.log catalogue_charts::postgres_tests'
$bx $box wait pg 600
```

Serve a commit of `apps/web` with your own files copied over it, then run a spec against that build. `in/specs` is a directory in the sandbox that holds your files at their repository paths:

```sh
$bx $box bg fix 'nn/scripts/boat/variant.sh fix origin/main in/specs && nn/scripts/boat/spec.sh fix first 2 tests/whats-new.spec.ts'
$bx $box wait fix 300
```

Exit code 1 means that a spec ran and failed. A failed build exits 2, and a run without outcomes exits 3. `spec.sh` prints one line per test with the assertion that failed, so check that a base or a mutant fails for the reason you expect.

Replay all of this on two new sandboxes with `scripts/boat/replay.sh BOX_A BOX_B`. It takes the commit that you have checked out, which must be on GitHub.
