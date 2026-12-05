import { DurableObject } from 'cloudflare:workers';
import { deliver, webhookEndpoint } from './runtime.mjs';

const CRON = '*/5 * * * *';
const INTERVAL = 300_000;
const WINDOW = 6;
const RANGE_BYTES = 1024;
const JSON_BYTES = 65_536;
const DEADLINE_MS = 15_000;
const SESSION_ID = 'nntune-music-canary';
const ORIGINS = {
  production: ['https://nntune.com', 'https://stream.nntune.com'],
  test: ['https://staging.nntune.com', 'https://stream-staging.nntune.com'],
};

function config(env) {
  try {
    const { key, track, accessId, accessSecret } = JSON.parse(env.MUSIC_CANARY_CONFIG);
    if (![key, track, accessId, accessSecret].every((value) => typeof value === 'string')) return null;
    if (!/^ntk_[A-Za-z0-9]{43}$/.test(key)
      || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(track)
      || ![accessId, accessSecret].every((value) => /^[A-Za-z0-9._-]{1,256}$/.test(value))) return null;
    const [api, stream] = ORIGINS[env.ALERT_MODE];
    return { api, stream, track, headers: {
      authorization: `Bearer ${key}`,
      'cf-access-client-id': accessId,
      'cf-access-client-secret': accessSecret,
    } };
  } catch {
    return null;
  }
}

async function readBounded(response, limit, onFirstByte = () => {}) {
  const reader = response.body?.getReader();
  if (!reader) throw new Error('missing body');
  const bytes = new Uint8Array(limit);
  let length = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return bytes.subarray(0, length);
      if (!value.byteLength) continue;
      if (length === 0) onFirstByte();
      if (length + value.byteLength > limit) throw new Error('oversize body');
      bytes.set(value, length);
      length += value.byteLength;
    }
  } finally {
    // Cancel oversized responses without making their cleanup part of the deadline.
    void reader.cancel().catch(() => {});
  }
}

async function json(response) {
  if (response.status !== 200 || !/^application\/json\b/i.test(response.headers.get('content-type') ?? '')) {
    void response.body?.cancel().catch(() => {});
    throw new Error('invalid API response');
  }
  return JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(await readBounded(response, JSON_BYTES)));
}

async function probe(env) {
  const settings = config(env);
  if (settings === null) return { failure: 'configuration' };
  const { api, stream, track, headers } = settings;
  const options = { signal: AbortSignal.timeout(DEADLINE_MS), redirect: 'manual', cache: 'no-store' };
  let failure = 'catalogue';
  try {
    const page = await json(await fetch(`${api}/v1/tracks?limit=1`, { ...options, headers }));
    if (!Array.isArray(page?.items) || page.items.length !== 1 || typeof page.items[0]?.mbid !== 'string') {
      return { failure };
    }

    failure = 'play';
    const play = await json(await fetch(`${api}/v1/plays`, {
      ...options, method: 'POST', headers: { ...headers, 'content-type': 'application/json' },
      body: JSON.stringify({ track_id: track, session_id: SESSION_ID }),
    }));
    if (play?.stream_url !== `${stream}/play/${track}` || typeof play.grant !== 'string'
      || !/^[A-Za-z0-9._-]{1,4096}$/.test(play.grant)) return { failure };

    failure = 'stream';
    const start = performance.now();
    const media = await fetch(play.stream_url, {
      ...options, headers: { authorization: `Bearer ${play.grant}`, range: 'bytes=0-1023' },
    });
    const range = /^bytes 0-1023\/([1-9][0-9]{3,15})$/.exec(media.headers.get('content-range') ?? '');
    if (media.status !== 206 || range === null || Number(range[1]) < RANGE_BYTES) {
      void media.body?.cancel().catch(() => {});
      return { failure };
    }
    let firstByteMs;
    const bytes = await readBounded(media, RANGE_BYTES, () => {
      firstByteMs = Math.round(performance.now() - start);
    });
    return bytes.length === RANGE_BYTES ? { firstByteMs } : { failure };
  } catch {
    return { failure };
  }
}

function verdict(history) {
  const latest = history.at(-1);
  const previous = history.at(-2);
  const window = history.filter(({ slot }) => slot > latest.slot - WINDOW * INTERVAL);
  const latencies = window.map(({ firstByteMs }) => firstByteMs).filter(Number.isFinite).sort((a, b) => a - b);
  const p95Ms = window.length === WINDOW && latencies.length
    ? latencies[Math.ceil(0.95 * latencies.length) - 1] : null;
  return {
    p95Ms,
    broken: Boolean(latest.failure && previous?.failure && latest.slot - previous.slot === INTERVAL),
    slow: p95Ms > 800,
  };
}

export class MusicCanary extends DurableObject {
  async run(slot) {
    return this.ctx.blockConcurrencyWhile(async () => {
      const history = (await this.ctx.storage.get('readings')) ?? [];
      if (history.at(-1)?.slot >= slot) return null;
      const reading = { slot, ...await probe(this.env) };
      const next = [...history, reading].slice(-WINDOW);
      const after = verdict(next);
      const before = history.length ? verdict(history) : {};
      await this.ctx.storage.put('readings', next);

      const reasons = [];
      if (after.broken && !before.broken) reasons.push(`two consecutive failures (latest: ${reading.failure})`);
      if (after.slow && !before.slow) reasons.push(`30-minute first-byte p95 ${after.p95Ms} ms`);
      let delivered = null;
      if (reasons.length) {
        const endpoint = webhookEndpoint(this.env.OPS_ALERT_WEBHOOK_URL);
        const mode = this.env.ALERT_MODE === 'production' ? 'Production' : 'Staging';
        delivered = endpoint !== null && await deliver(`${endpoint}?wait=true`, {
          content: `${mode} TWO Music playback canary: ${reasons.join('; ')}.`,
          allowed_mentions: { parse: [] },
        });
      }
      return { ...reading, p95Ms: after.p95Ms, delivered };
    });
  }
}

export async function scheduledCanary(event, env) {
  if (env.MUSIC_CANARY_ENABLED !== 'true' || event.cron !== CRON) return;
  try {
    const result = await env.MUSIC_CANARY_STATE.getByName('playback').run(event.scheduledTime);
    if (result !== null) console.log({ event: 'music-playback-canary', sha: env.MUSIC_CANARY_BUILD_SHA, ...result });
  } catch {
    throw new Error('Music playback canary state unavailable');
  }
}
