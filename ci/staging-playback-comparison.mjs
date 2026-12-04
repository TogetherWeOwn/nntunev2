import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { cloudflare, HEX, SHA, UUID, requireMatch } from './production-first-launch-provider.mjs';
import { fixtureFrom, measureBoth } from '../e2e/private-staging/measure-first-byte.mjs';

const workers = ['api', 'stream', 'web'];
const selector = 'PRIVATE_PLAYBACK_PIPELINED_FIRST_BYTE';
const env = process.env;

export async function active(api, account, worker) {
  requireMatch(HEX.test(account) && workers.includes(worker), 'Invalid staging Worker identity');
  const path = `/accounts/${account}/workers/scripts/nntune-${worker}-staging`;
  const [{ result }, { result: subdomain }] = await Promise.all([api(`${path}/deployments`), api(`${path}/subdomain`)]);
  requireMatch(subdomain?.enabled === false && subdomain.previews_enabled === false,
    'Staging trial must use only the protected origin');
  const current = result?.deployments?.[0];
  const version = current?.versions?.[0];
  requireMatch(UUID.test(current?.id) && current.strategy === 'percentage' &&
    current.versions?.length === 1 && version?.percentage === 100 && UUID.test(version.version_id),
  'Staging serving version was not pinned');
  const { result: detail } = await api(`${path}/versions/${version.version_id}`);
  const rows = detail?.resources?.bindings;
  requireMatch(detail?.id === version.version_id && Array.isArray(rows), 'Staging version bindings unavailable');
  const bindings = new Map(rows.map(binding => [binding.name, binding]));
  requireMatch(bindings.size === rows.length, 'Duplicate staging version binding');
  return { path, deployment: current.id, version: version.version_id, bindings };
}

function requireDisarmed(worker, live) {
  if (worker === 'web') return;
  const playback = live.bindings.get('PRIVATE_PLAYBACK_ENABLED')?.text;
  const inactivePins = /^PRIVATE_TRIAL_(?:[A-Z]+_DB_ROLE|DATABASE_OID|IDENTITY_RUNNER)$/;
  requireMatch((playback === 'false' || worker === 'api' && playback === undefined) &&
    !live.bindings.has(selector) && ![...live.bindings.keys()].some(name =>
      (name.startsWith('PRIVATE_TRIAL_') && !inactivePins.test(name)) ||
      name.startsWith('PRIVATE_PLAYBACK_S3_ENV_') || name === 'PRIVATE_LISTENING_COHORT'),
  'Staging comparison baseline is armed');
}

export function requireStream(live, sha, pipelined) {
  const binding = live.bindings.get(selector);
  requireMatch(live.bindings.get('BUILD_SHA')?.text === sha &&
    live.bindings.get('ENVIRONMENT')?.text === 'staging' &&
    live.bindings.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'true' &&
    live.bindings.get('PRIVATE_PLAYBACK_S3_BUCKET')?.text === 'nntune-staging' &&
    (pipelined ? binding?.text === 'true' && binding.type === 'plain_text' : !binding),
  'Unexpected staging Stream arm');
}

async function capture(api, account) {
  fixtureFrom(env.COMPARISON_FIXTURE);
  const baseline = {};
  for (const worker of workers) {
    const live = await active(api, account, worker);
    requireDisarmed(worker, live);
    baseline[worker] = live.version;
  }
  appendFileSync(env.GITHUB_OUTPUT, `baseline=${JSON.stringify(baseline)}\n`);
  appendFileSync(env.GITHUB_STEP_SUMMARY, `Disarmed staging rollback versions\n\n\`\`\`json\n${JSON.stringify(baseline, null, 2)}\n\`\`\`\n`);
}

async function restore(api, account) {
  const baseline = JSON.parse(env.BASELINE);
  requireMatch(isDeepStrictEqual(Object.keys(baseline).sort(), workers) &&
    workers.every(worker => UUID.test(baseline[worker])), 'Invalid staging rollback pins');
  const outcomes = await Promise.allSettled(workers.map(async worker => {
    const live = await active(api, account, worker);
    const version = baseline[worker];
    if (live.version !== version) {
      await api(`${live.path}/deployments`, 'POST', {
        strategy: 'percentage', versions: [{ version_id: version, percentage: 100 }],
      });
    }
    const restored = await active(api, account, worker);
    requireMatch(restored.version === version, 'Staging rollback was not verified');
    requireDisarmed(worker, restored);
    console.log(`Restored ${worker} ${restored.version} (${restored.deployment})`);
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

async function compare(api, account) {
  const { GITHUB_SHA: sha, GITHUB_RUN_ID: run } = env;
  const serial = {};
  for (const worker of workers) {
    const pin = JSON.parse(env[`${worker.toUpperCase()}_PIN`]);
    const live = await active(api, account, worker);
    requireMatch(SHA.test(sha) && pin.build_sha === sha && pin.run_id === Number(run) && pin.run_attempt === 1 &&
      live.version === pin.version_id && live.deployment === pin.deployment_id, 'Staging playback pin differs');
    serial[worker] = live;
  }
  requireStream(serial.stream, sha, false);
  const access = { 'CF-Access-Client-Id': env.CF_ACCESS_CLIENT_ID, 'CF-Access-Client-Secret': env.CF_ACCESS_CLIENT_SECRET };
  requireMatch(Object.values(access).every(Boolean), 'Protected staging Access credentials unavailable');
  const logs = cloudflare(env.WORKERS_OBSERVABILITY_TOKEN);
  let pipelined;
  let serialEnd;
  const samples = await measureBoth(env.COMPARISON_FIXTURE, async () => {
    serialEnd = Date.now();
    execFileSync('npx', ['--yes', 'wrangler@4.162.0', 'deploy', '--env', 'staging',
      '--var', `BUILD_SHA:${sha}`, '--var', `${selector}:true`], {
      cwd: join(env.RUNNER_TEMP, 'comparison-stream'), stdio: 'ignore', timeout: 180_000,
    });
    pipelined = await active(api, account, 'stream');
    requireStream(pipelined, sha, true);
    const otherBindings = new Map(pipelined.bindings);
    otherBindings.delete(selector);
    requireMatch(serial.stream.version !== pipelined.version && isDeepStrictEqual(serial.stream.bindings, otherBindings),
      'The two Stream arms differ beyond the first-byte selector');
  }, access);
  const ended = Date.now();
  for (const worker of workers) {
    const live = await active(api, account, worker);
    requireMatch(live.deployment === (worker === 'stream' ? pipelined : serial[worker]).deployment,
      'Staging playback deployment changed during sampling');
  }
  requireMatch(new Set([...samples.serial, ...samples.pipelined].map(sample => sample.range)).size === 1,
    'The two arms served different audio ranges');
  const summary = { build_sha: sha };
  for (const [arm, rows, pin, end] of [
    ['serial', samples.serial, serial.stream, serialEnd], ['pipelined', samples.pipelined, pipelined, ended],
  ]) {
    summary[arm] = { samples: rows.length, version: pin.version, deployment: pin.deployment,
      response_start_ms: stats(rows.map(row => row.timing)), first_body_byte_ms: stats(rows.map(row => row.firstByte)),
      stream_wall_ms: await streamTiming(logs, account, rows, pin.version, end) };
  }
  appendFileSync(env.GITHUB_STEP_SUMMARY, `\n\`\`\`json\n${JSON.stringify(summary, null, 2)}\n\`\`\`\n`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const command = { capture, compare, restore }[process.argv[2]];
  try {
    await command(cloudflare(env.CLOUDFLARE_API_TOKEN), env.CLOUDFLARE_ACCOUNT_ID);
  } catch {
    // Browser errors may include a URL, a session or a media grant. Keep them out of Actions logs.
    console.error(command === restore ? 'Protected staging rollback did not verify.' : 'Protected staging comparison did not verify.');
    if (command === restore) console.error('Use the captured disarmed version pins for recovery.');
    process.exitCode = 1;
  }
}
