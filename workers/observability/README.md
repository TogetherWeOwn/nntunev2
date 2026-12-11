# Production alerts Worker

`worker-5xx.mjs` is the `nntune-alerts-production` Tail consumer. It posts to
Discord on the first HTTP 5xx from a production Worker, then holds a
five-minute cooldown for that Worker, and runs the optional playback canary in
`music-canary.mjs`. `runtime.mjs` holds the shared Discord delivery.

There is no deploy on merge. `.github/scripts/worker_5xx_alerts.py` deploys it
from the manually dispatched
[`production-worker-5xx-alert.yml`](../../.github/workflows/production-worker-5xx-alert.yml);
the [observability runbook](../../docs/runbook-observability.md) has the procedure.

```sh
node --test workers/observability/tests/worker-5xx.test.mjs workers/observability/tests/runtime.test.mjs
```
