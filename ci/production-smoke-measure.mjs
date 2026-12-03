import { createHash, randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';
import { productionSmokeAccess } from '../bin/smoke.mjs';
import { DOMAIN, HEX, UUID, requireMatch } from './production-first-launch-provider.mjs';

const digest = value => createHash('sha256').update(value).digest('hex');
const fixtures = new URL('../fixtures/synthetic-flac/private-staging/', import.meta.url);
const terminal = Object.freeze({
  started: 'private_storage_read_started',
  abort: 'private_storage_read_aborted',
  eof: 'private_storage_read_completed',
  delivered: 'private_storage_delivery_acknowledged',
});

async function observe(api, plan, signal, run) {
  const tails = `/accounts/${plan.account}/workers/scripts/nntune-stream/tails`;
  requireMatch(HEX.test(plan.observation), 'Invalid synthetic Stream observation pin');
  const { result } = await api(tails, 'POST', { filters: [{ search: plan.observation }] });
  requireMatch(UUID.test(result?.id), 'Invalid tail identity');
  let wire;
  const records = [];
  try {
    const url = new URL(result.url);
    requireMatch(url.protocol === 'wss:' && !url.username && !url.password &&
      /\.(workers\.dev|cloudflare\.com)$/.test(url.hostname), 'Unexpected Stream tail broker');
    wire = new WebSocket(url, 'trace-v1');
    wire.binaryType = 'arraybuffer';
    const ready = new Promise((resolve, reject) => {
      wire.addEventListener('open', () => { wire.send('{"debug":false}'); resolve(); }, { once: true });
      wire.addEventListener('error', () => reject(new Error('Stream tail unavailable')), { once: true });
    });
    wire.addEventListener('message', ({ data }) => {
      if (data instanceof ArrayBuffer) data = new TextDecoder().decode(data);
      if (typeof data !== 'string' || data.length > 2_000_000) return;
      try {
        const bundle = JSON.parse(data);
        for (const row of Array.isArray(bundle) ? bundle : [bundle]) {
          for (const log of row?.logs ?? []) for (const line of log.message ?? []) {
            if (typeof line !== 'string' || line.length > 8192) continue;
            const entry = JSON.parse(line);
            if (entry.worker === 'stream' && entry.fields?.observation_id === plan.observation &&
                HEX.test(entry.trace_id) && Object.values(terminal).includes(entry.event)) {
              if (records.length < 20) records.push(entry);
            }
          }
        }
      } catch { /* The broker can include ordinary non-JSON log lines. */ }
    });
    await Promise.race([ready, delay(8_000, undefined, { signal }).then(() => { throw new Error('Stream tail did not open'); })]);
    await run(async (trace, expected, bytes) => {
      for (let attempt = 0; attempt < 30; attempt++) {
        const rows = records.filter(row => row.trace_id === trace);
        const events = rows.map(row => row.event);
        if (events.length >= 3) {
          const delivery = rows.find(row => row.event === terminal.delivered);
          requireMatch(events.length === 3 && events[0] === terminal.started &&
            events.includes(terminal[expected]) && delivery?.fields.range_start === 0 &&
            delivery.fields.range_end === bytes, 'Stream terminal event or settlement differs');
          return;
        }
        await delay(500, undefined, { signal });
      }
      throw new Error('Missing Stream terminal and settlement evidence');
    });
  } finally {
    wire?.close();
    await api(tails + '/' + result.id, 'DELETE');
  }
}

function productionRequest(env, signal) {
  const { id, secret } = productionSmokeAccess(env);
  const origin = 'https://' + DOMAIN;
  return (path, session, { method = 'GET', body, headers = {}, cancel } = {}) => {
    requireMatch(path.startsWith('/') && !path.startsWith('//'), 'Invalid smoke request path');
    return fetch(origin + path, { method, body, redirect: 'manual',
      signal: AbortSignal.any([signal, AbortSignal.timeout(12_000), ...(cancel ? [cancel.signal] : [])]),
      headers: { 'CF-Access-Client-Id': id, 'CF-Access-Client-Secret': secret,
        ...(method !== 'GET' && { Origin: origin }),
        'Sec-Fetch-Site': 'same-origin', ...(session && { Cookie: '__Host-nntune-session=' + session }), ...headers } });
  };
}

export async function waitForSmokeApiVersion(plan, env, version, signal) {
  requireMatch(UUID.test(version) && HEX.test(plan.scope), 'Invalid smoke API readiness pins');
  const deadline = AbortSignal.any([signal, AbortSignal.timeout(35_000)]);
  const request = productionRequest(env, deadline);
  for (let attempt = 0; attempt < 30 && !deadline.aborted; attempt++) {
    const response = await request('/healthz', undefined, {
      headers: { 'x-nntune-smoke-scope': plan.scope, 'Cache-Control': 'no-cache' },
    }).catch(() => null);
    if (response) {
      const ready = response.ok && response.headers.get('x-nntune-smoke-version') === version;
      await response.body?.cancel();
      if (ready) return;
    }
    await delay(1_000, undefined, { signal: deadline }).catch(() => {});
  }
  throw new Error('Exact smoke API data-plane version unavailable');
}

export async function publishProductionCompanion(plan, env, signal) {
  requireMatch(UUID.test(plan.companion), 'Invalid synthetic companion identity');
  const body = readFileSync(new URL('tone-b.flac', fixtures));
  const response = await productionRequest(env, signal)('/v1/admin/private-trial/upload', plan.ownerSession, {
    method: 'POST', body, headers: { 'Content-Type': 'audio/flac' },
  });
  const result = response.ok ? await response.json() : null;
  requireMatch(result?.trackId === plan.companion && result.sha256 === digest(body),
    'Synthetic companion publication differs');
}

export async function measureProductionSmoke(api, plan, env, signal) {
  const request = productionRequest(env, signal);
  const [fresh, companion] = ['tone-a.flac', 'tone-b.flac'].map(file => readFileSync(new URL(file, fixtures)));
  const library = async () => {
    const res = await request('/api/library', plan.listenerSession);
    requireMatch(res.ok, 'Protected listener Library refused');
    const data = await res.json();
    return (Array.isArray(data) ? data : data.items).map(row => row.id);
  };
  for (let attempt = 0; attempt < 10; ++attempt) {
    if ((await library().catch(() => [])).includes(plan.companion)) break;
    await delay(500, undefined, { signal });
  }
  const before = await library();
  requireMatch(UUID.test(plan.companion) && before.includes(plan.companion), 'Synthetic companion not admitted');
  const upload = await request('/v1/admin/private-trial/upload', plan.ownerSession, {
    method: 'POST', body: fresh, headers: { 'Content-Type': 'audio/flac' },
  });
  const publication = upload.ok ? await upload.json() : null;
  requireMatch(UUID.test(publication?.trackId) && publication.sha256 === digest(fresh) &&
    !before.includes(publication.trackId), 'Synthetic publication pin differs');
  const after = await library();
  requireMatch(after.includes(publication.trackId) && after.length === 2, 'Synthetic Library contents differ');
  requireMatch((await request('/api/library')).status === 401 &&
    (await request('/api/library', plan.outsiderSession)).status === 403, 'Synthetic access refusals differ');
  const bindingRes = await request('/v1/me/likes/session', plan.listenerSession);
  const binding = bindingRes.ok ? (await bindingRes.json()).session_binding : null;
  requireMatch(/^[a-zA-Z0-9_-]{43}$/.test(binding), 'Synthetic playback binding unavailable');
  const play = async track => {
    const session = randomUUID();
    const res = await request('/v1/plays', plan.listenerSession, {
      method: 'POST', body: JSON.stringify({ track_id: track, session_id: session }),
      headers: { 'Content-Type': 'application/json', 'x-nntune-browser-playback': '1',
        'x-nntune-session-binding': binding },
    });
    const ack = res.ok ? await res.json() : null;
    requireMatch(ack?.trackId === track && ack.playbackSessionId === session && ack.sessionBinding === binding &&
      /^private_[a-zA-Z0-9_-]{22}$/.test(ack.playId),
      'Synthetic play grant differs');
    return `/v1/plays/media/${track}/${session}/${ack.playId}`;
  };
  const seek = await request(await play(publication.trackId), plan.listenerSession, { headers: { Range: 'bytes=65536-69631' } });
  requireMatch(seek.status === 206 && Buffer.from(await seek.arrayBuffer()).equals(fresh.subarray(65536, 69632)),
    'Synthetic seek range differs');
  await observe(api, plan, signal, async witness => {
    for (const [mode, bytes] of [['abort', 65536], ['eof', companion.length]]) {
      const cancel = new AbortController();
      const res = await request(await play(plan.companion), plan.listenerSession, { cancel });
      const ray = res.headers.get('cf-ray')?.split('-')[0];
      requireMatch(res.ok && /^[a-f0-9]{16}$/.test(ray), 'Synthetic Stream request trace unavailable');
      if (mode === 'abort') {
        const reader = res.body.getReader();
        let length = 0;
        while (length < bytes) {
          const { value, done } = await reader.read();
          requireMatch(!done && length + value.length <= bytes &&
            Buffer.from(value).equals(companion.subarray(length, length + value.length)), 'Synthetic paced prefix differs');
          length += value.length;
        }
        cancel.abort();
      } else {
        requireMatch(Buffer.from(await res.arrayBuffer()).equals(companion), 'Synthetic EOF bytes differ');
      }
      await witness(ray + '0'.repeat(16), mode, bytes);
    }
  });
}
