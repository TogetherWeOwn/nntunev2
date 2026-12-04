import { appendFileSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { isDeepStrictEqual } from 'node:util';
import { cloudflare, HEX, SHA, UUID, requireMatch, serving } from './production-first-launch-provider.mjs';
import { fixtureFrom } from '../e2e/private-staging/measure-first-byte.mjs';

const workers = ['api', 'web', 'stream'];
const selector = 'PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE';
const env = process.env;
const temp = name => join(env.RUNNER_TEMP, `${name}.json`);

async function bindings(api, { path, version }) {
  const { result: detail } = await api(`${path}/versions/${version}`);
  const rows = detail?.resources?.bindings;
  requireMatch(detail?.id === version && Array.isArray(rows), 'Staging version bindings unavailable');
  const byName = new Map(rows.map(binding => [binding.name, binding]));
  requireMatch(byName.size === rows.length, 'Duplicate staging version binding');
  return byName;
}

function requireDisarmed(worker, active, secrets) {
  if (worker === 'web') return;
  const playback = active.get('PRIVATE_PLAYBACK_ENABLED')?.text;
  const inactivePins = /^PRIVATE_TRIAL_(?:[A-Z]+_DB_ROLE|DATABASE_OID|IDENTITY_RUNNER)$/;
  requireMatch((playback === 'false' || worker === 'api' && playback === undefined) &&
    !active.has(selector) && ![...active.keys(), ...secrets].some(name =>
      (name.startsWith('PRIVATE_TRIAL_') && !inactivePins.test(name)) ||
      name.startsWith('PRIVATE_PLAYBACK_S3_ENV_') || name === 'PRIVATE_LISTENING_COHORT'),
  'Staging comparison baseline is armed');
}

async function secretNames(api, { path }) {
  const { result } = await api(`${path}/secrets`);
  requireMatch(Array.isArray(result) && result.every(row => /^[A-Za-z0-9_]+$/.test(row?.name ?? '')),
    'Staging secret inventory unavailable');
  return result.map(row => row.name).sort();
}

async function capture(api, account) {
  fixtureFrom(env.COMPARISON_FIXTURE);
  const baseline = {};
  for (const worker of workers) {
    const live = await serving(api, account, `nntune-${worker}-staging`);
    const secrets = await secretNames(api, live);
    requireDisarmed(worker, await bindings(api, live), secrets);
    baseline[worker] = { version: live.version, secrets };
  }
  appendFileSync(env.GITHUB_OUTPUT, `baseline=${JSON.stringify(baseline)}\n`);
  const versions = workers.map(worker => `- ${worker}: ${baseline[worker].version}`).join('\n');
  appendFileSync(env.GITHUB_STEP_SUMMARY, `Disarmed staging rollback versions\n\n${versions}\n`);
}

async function restore(api, account) {
  const baseline = JSON.parse(env.BASELINE);
  requireMatch(Object.keys(baseline).length === workers.length &&
    workers.every(worker => UUID.test(baseline[worker]?.version)), 'Invalid staging rollback pins');
  const outcomes = await Promise.allSettled(workers.map(async worker => {
    const name = `nntune-${worker}-staging`;
    const live = await serving(api, account, name);
    const { version, secrets } = baseline[worker];
    if (live.version !== version) {
      requireMatch((await bindings(api, live)).get('BUILD_SHA')?.text === env.GITHUB_SHA,
        'Staging rollback would overwrite another build');
      await api(`${live.path}/deployments`, 'POST', {
        strategy: 'percentage', versions: [{ version_id: version, percentage: 100 }],
      });
    }
    const restored = await serving(api, account, name);
    requireMatch(restored.version === version && isDeepStrictEqual(await secretNames(api, restored), secrets),
      'Staging rollback or secret inventory was not verified');
    requireDisarmed(worker, await bindings(api, restored), secrets);
    console.log(`Restored ${worker} ${restored.version} (${restored.id})`);
  }));
  requireMatch(outcomes.every(outcome => outcome.status === 'fulfilled'), 'Staging restoration incomplete');
}

function percentile(samples, q) {
  const sorted = [...samples].sort((a, b) => a - b);
  return Math.round(sorted[Math.ceil(sorted.length * q) - 1] * 1000) / 1000;
}

const stats = values => ({ p50: percentile(values, 0.5), p95: percentile(values, 0.95) });

async function streamTiming(logs, account, samples, version, ended) {
  const traces = new Set(samples.map(sample => sample.trace));
  requireMatch(traces.size === 30, 'The same playback trace was counted twice');
  for (const pause of [0, 3, 6, 12, 20]) {
    await delay(pause * 1000);
    const { result } = await logs(`/accounts/${account}/workers/observability/telemetry/query`, 'POST', {
      queryId: 'staging-first-byte', dry: true, view: 'events', limit: 2000,
      timeframe: { from: samples[0].started - 2000, to: ended + 2000 },
      parameters: { filters: [{ key: '$metadata.service', operation: 'eq', type: 'string', value: 'nntune-stream-staging' }] },
    });
    const times = new Map();
    for (const event of result?.events?.events ?? []) {
      const { trace_id: trace, event: type, fields } = event.source ?? {};
      if (type !== 'stream.request.served' || !traces.has(trace)) continue;
      requireMatch(event.$workers?.scriptVersion?.id === version && fields?.build_sha === env.GITHUB_SHA &&
        fields.route === 'GET /play/{track_id}' && fields.status_code === 206 && !times.has(trace) &&
        Number.isSafeInteger(fields.duration_ms) && fields.duration_ms >= 0, 'Stream timing identity differs');
      times.set(trace, fields.duration_ms);
    }
    if (times.size === traces.size) return stats(times.values());
  }
  throw new Error('Missing matching Stream timings for the browser samples');
}

async function pins(api, account, arm) {
  const { GITHUB_SHA: sha, GITHUB_RUN_ID: run } = env;
  for (const worker of workers) {
    const pin = JSON.parse(env[`${worker.toUpperCase()}_PIN`]);
    const live = await serving(api, account, `nntune-${worker}-staging`);
    requireMatch(SHA.test(sha) && pin.build_sha === sha && pin.run_id === Number(run) && pin.run_attempt === 1 &&
      UUID.test(pin.version_id) && UUID.test(pin.deployment_id), 'Staging playback pin differs');
    if (worker !== 'stream' || arm === 'serial') {
      requireMatch(live.version === pin.version_id && live.id === pin.deployment_id, 'Staging serving version differs');
    }
    if (worker !== 'stream') continue;
    const serial = await bindings(api, { ...live, version: pin.version_id });
    requireMatch(!serial.has(selector) && serial.get('BUILD_SHA')?.text === sha &&
      serial.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'true' &&
      serial.get('PRIVATE_PLAYBACK_S3_BUCKET')?.text === 'nntune-staging', 'Unexpected serial Stream arm');
    if (arm !== 'serial') {
      const current = await bindings(api, live);
      requireMatch(current.get(selector)?.text === 'true' && current.get(selector)?.type === 'plain_text',
        'Pipelined Stream selector unavailable');
      current.delete(selector);
      requireMatch(isDeepStrictEqual(current, serial), 'Stream bindings differ beyond the first-byte selector');
    }
    return { version: live.version, deployment: live.id };
  }
}

async function report(api, account) {
  const pipelined = await pins(api, account, 'pipelined');
  const serial = JSON.parse(env.STREAM_PIN);
  const logs = cloudflare(env.WORKERS_OBSERVABILITY_TOKEN);
  const ranges = new Set();
  const summary = { build_sha: env.GITHUB_SHA };
  for (const [arm, stream] of [
    ['serial', { version: serial.version_id, deployment: serial.deployment_id }], ['pipelined', pipelined],
  ]) {
    const { rows, ended } = JSON.parse(readFileSync(temp(`audio-${arm}`), 'utf8'));
    requireMatch(rows.length === 30 && Number.isSafeInteger(ended), 'Incomplete staging playback samples');
    rows.forEach(row => ranges.add(row.range));
    summary[arm] = { samples: rows.length, ...stream,
      response_start_ms: stats(rows.map(row => row.timing)), first_body_byte_ms: stats(rows.map(row => row.firstByte)),
      stream_wall_ms: await streamTiming(logs, account, rows, stream.version, ended) };
  }
  requireMatch(ranges.size === 1, 'The two arms served different audio ranges');
  appendFileSync(env.GITHUB_STEP_SUMMARY, `\n\`\`\`json\n${JSON.stringify(summary, null, 2)}\n\`\`\`\n`);
}

const phase = process.argv[2];
try {
  requireMatch(HEX.test(env.CLOUDFLARE_ACCOUNT_ID), 'Missing Cloudflare account identity');
  await { capture, restore, report, serial: pins, pipelined: pins }[phase](
    cloudflare(env.CLOUDFLARE_API_TOKEN), env.CLOUDFLARE_ACCOUNT_ID, phase);
} catch {
  console.error(`Protected staging ${phase} did not verify.`);
  process.exitCode = 1;
}
