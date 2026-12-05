import { DurableObject } from 'cloudflare:workers';
import { deliver, webhookEndpoint } from './runtime.mjs';

const PRODUCTION_WORKERS = new Set([
  'nntune-api', 'nntune-web', 'nntune-stream', 'nntune-ingest',
  'nntune-mb-production', 'nntune-dropbox-production', 'nntune-mail-relay',
]);
const TEST_WORKER = 'ts-nntunev2-cx5xx';
const WINDOW_MS = 60_000;
const COOLDOWN_MS = 300_000;
const STATE_KEY = 'burst';

function acceptsWorker(mode, script) {
  return mode === 'production' ? PRODUCTION_WORKERS.has(script)
    : mode === 'test' && script === TEST_WORKER;
}

export default {
  tail(events, env, ctx) {
    const failures = new Map();
    for (const trace of events) {
      const script = trace.scriptName;
      if (!acceptsWorker(env.ALERT_MODE, script)) continue;
      const status = trace.event?.response?.status;
      if (!Number.isInteger(status) || status < 500 || status > 599) continue;
      failures.set(script, Math.min(2, (failures.get(script) ?? 0) + 1));
    }
    for (const [script, count] of failures) {
      ctx.waitUntil(env.BURSTS.getByName(script).observe(script, count));
    }
  },
  fetch() {
    return new Response(null, { status: 404 });
  },
};

export class Worker5xxBurst extends DurableObject {
  async observe(script, count) {
    if (!acceptsWorker(this.env.ALERT_MODE, script) || (count !== 1 && count !== 2)) return;
    const endpoint = webhookEndpoint(this.env.OPS_ALERT_WEBHOOK_URL);
    const account = this.env.LOGS_ACCOUNT_ID;
    if (endpoint === null || typeof account !== 'string' || !/^[0-9a-f]{32}$/.test(account)) return;

    const now = Date.now();
    const first = await this.ctx.storage.transaction(async (tx) => {
      const state = await tx.get(STATE_KEY);
      if (state?.cooldownUntil > now) return null;
      // A receipt at the boundary begins the next window. Capture time after
      // reading the input but before storage so retries preserve the window.
      const earlier = state?.first;
      if (count === 1 && (earlier === undefined || now - earlier >= WINDOW_MS)) {
        await tx.put(STATE_KEY, { first: now });
        return null;
      }
      await tx.put(STATE_KEY, { cooldownUntil: now + COOLDOWN_MS });
      if (this.env.ALERT_MODE === 'test') await tx.delete('synthetic-delivery');
      return earlier !== undefined && now - earlier < WINDOW_MS ? earlier : now;
    });
    if (first === null) return;

    const logs = `https://dash.cloudflare.com/${account}/workers/services/view/${script}/production/observability/logs`;
    const environment = this.env.ALERT_MODE === 'test' ? 'Synthetic' : 'Production';
    const accepted = await deliver(`${endpoint}?wait=true`, {
      content: `${environment} Worker 5xx burst on ${script}. At least two HTTP 5xx responses within 60 seconds. First received ${new Date(first).toISOString()}.\n${logs}`,
      allowed_mentions: { parse: [] },
    });
    if (accepted && this.env.ALERT_MODE === 'test') {
      await this.ctx.storage.put('synthetic-delivery', now);
    }
  }

  async syntheticDelivery() {
    if (this.env.ALERT_MODE === 'test') {
      return (await this.ctx.storage.get('synthetic-delivery')) ?? null;
    }
    return null;
  }
}
