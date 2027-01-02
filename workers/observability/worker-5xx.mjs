import { DurableObject } from 'cloudflare:workers';
import { deliver, webhookEndpoint } from './runtime.mjs';
import { scheduledCanary } from './music-canary.mjs';
export { MusicCanary } from './music-canary.mjs';

const PRODUCTION_WORKERS = new Set([
  'nntune-api', 'nntune-web', 'nntune-stream', 'nntune-ingest',
  'nntune-mb-production', 'nntune-dropbox-production', 'nntune-mail-relay',
]);
const TEST_WORKER = 'ts-nntunev2-cx5xx';
const PRODUCTION_PROOF_WORKER = 'ts-nntunev2-cx5xxprod';
const COOLDOWN_MS = 300_000;
const STATE_KEY = 'cooldownUntil';
const KNOWN_ERROR_NAMES = new Set([
  'Error', 'TypeError', 'RangeError', 'ReferenceError', 'SyntaxError', 'URIError', 'EvalError',
  'DOMException', 'AbortError', 'TimeoutError',
]);

function isSynthetic(mode, script) {
  return (mode === 'test' && script === TEST_WORKER)
    || (mode === 'production' && script === PRODUCTION_PROOF_WORKER);
}

function acceptsWorker(mode, script) {
  return (mode === 'production' && PRODUCTION_WORKERS.has(script)) || isSynthetic(mode, script);
}

export default {
  tail(events, env, ctx) {
    const failures = new Set();
    for (const trace of events) {
      const script = trace.scriptName;
      if (!acceptsWorker(env.ALERT_MODE, script)) continue;
      const status = trace.event?.response?.status;
      if (!Number.isInteger(status) || status < 500 || status > 599) continue;
      failures.add(script);
    }
    for (const script of failures) {
      ctx.waitUntil(
        env.BURSTS.getByName(script).observe(script).catch((error) => {
          console.error(JSON.stringify({
            event: 'worker_5xx_observe_failed',
            script,
            error: error instanceof Error && KNOWN_ERROR_NAMES.has(error.name) ? error.name : 'unknown',
          }));
        }),
      );
    }
  },
  scheduled: scheduledCanary,
  fetch() {
    return new Response(null, { status: 404 });
  },
};

export class Worker5xxBurst extends DurableObject {
  async observe(script) {
    const mode = this.env.ALERT_MODE;
    if (!acceptsWorker(mode, script)) return;
    const endpoint = webhookEndpoint(this.env.OPS_ALERT_WEBHOOK_URL);
    const account = this.env.LOGS_ACCOUNT_ID;
    if (endpoint === null || typeof account !== 'string' || !/^[0-9a-f]{32}$/.test(account)) return;

    const now = Date.now();
    const reserved = await this.ctx.storage.transaction(async (tx) => {
      if (await tx.get(STATE_KEY) > now) return false;
      await tx.put(STATE_KEY, now + COOLDOWN_MS);
      return true;
    });
    if (!reserved) return;

    const synthetic = isSynthetic(mode, script);
    const logs = synthetic ? ''
      : `\nhttps://dash.cloudflare.com/${account}/workers/services/view/${script}/production/observability/logs`;
    const label = synthetic ? `Synthetic (${mode === 'production' ? 'production' : 'staging'} proof)` : 'Production';
    const accepted = await deliver(`${endpoint}?wait=true`, {
      content: `${label} Worker 5xx on ${script}. First received ${new Date(now).toISOString()}.${logs}`,
      allowed_mentions: { parse: [] },
    });
    if (accepted && synthetic) {
      await this.ctx.storage.put('synthetic-delivery', now);
    }
  }

  async syntheticDelivery() {
    return (await this.ctx.storage.get('synthetic-delivery')) ?? null;
  }
}
