import { createHash } from 'node:crypto';
import { appendFileSync, readFileSync } from 'node:fs';
import { setTimeout as delay } from 'node:timers/promises';
import { isDeepStrictEqual } from 'node:util';
import { productionSmokeAccess, verifyProductionAccessDenial } from '../../bin/smoke.mjs';
import { cloudflare, HEX, SHA, UUID, listing, requireMatch } from '../production-first-launch-provider.mjs';
import { bindingFreeVersion } from './seed.mjs';

const seed = readFileSync(new URL('./worker.mjs', import.meta.url));
const seedHash = 'b0ac2afcd2d3426f135732c7fb03f17c96237bf0052b3e00b892cf9710d0f821';
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const message = 'NNTune is temporarily unavailable.';
const productionOrigin = 'https://nntune.com';
const allocation = (version_id) => [{ version_id, percentage: 100 }];

export async function verifyResponse(origin, styled, headers, request = fetch) {
  for (const [path, accept, html] of [['/', 'text/html', styled], ['/api/build', 'text/plain', false]]) {
    const response = await request(origin + path, { redirect: 'error', signal: AbortSignal.timeout(5000),
      headers: { ...headers, accept } });
    requireMatch(response.status === 503 && response.headers.get('cache-control') === 'no-store' &&
      response.headers.get('x-robots-tag') === 'noindex' &&
      response.headers.get('content-type') === (html ? 'text/html; charset=utf-8' : 'text/plain; charset=utf-8') &&
      (!styled || response.headers.get('vary')?.toLowerCase().split(',').some(value => value.trim() === 'accept')),
    'Maintenance response headers differ');
    const body = await response.text();
    requireMatch(html ? body.includes('<h1>' + message + '</h1>') : body === message + '\n',
      'Maintenance response body differs');
  }
}

export async function release(mode, env, code, api, probe) {
  const { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, WORKER_ID: worker,
    BASE_DEPLOYMENT: baseId, LIVE_DEPLOYMENT: liveId, STAGED_MODULE: staged } = env;
  const production = mode === 'deploy' || mode === 'rollback';
  const name = production ? 'nntune-web' : mode === 'test' ? `ts-nntunev2-160dmaint${env.GITHUB_RUN_ID}` : 'nntune-maintenance-staging';
  const module = hash(code);
  const styled = module !== seedHash;
  requireMatch(['test', 'staging', 'deploy', 'rollback'].includes(mode) && HEX.test(account ?? '') &&
    SHA.test(sha ?? '') && code.length > 0 && code.length <= 32768 && hash(seed) === seedHash &&
    (mode !== 'test' || /^[1-9][0-9]{0,15}$/.test(env.GITHUB_RUN_ID ?? '')) &&
    (!production || (HEX.test(worker ?? '') && UUID.test(baseId ?? '') && styled)) &&
    (mode !== 'deploy' || module === staged) && (mode !== 'rollback' || UUID.test(liveId ?? '')),
  'Invalid maintenance release pins');

  const root = `/accounts/${account}/workers`;
  const script = `${root}/scripts/${name}`;
  let id = worker;
  let origin = productionOrigin;
  if (!production) {
    const { result } = await api(root + '/subdomain');
    const workers = (await listing(api, root + '/workers')).filter(row => row?.name === name);
    requireMatch(/^[a-z0-9-]+$/.test(result?.subdomain ?? '') && workers.length === 1 &&
      HEX.test(workers[0].id ?? ''), 'Isolated maintenance Worker not found');
    id = workers[0].id;
    origin = `https://${name}.${result.subdomain}.workers.dev`;
  }
  const pinned = `${root}/workers/${id}`;
  let references;
  async function history() {
    const [{ result: state }, { result }] = await Promise.all([api(pinned), api(script + '/deployments')]);
    requireMatch(state?.id === id && state.name === name && state.subdomain?.enabled === !production &&
      state.subdomain.previews_enabled === false && Array.isArray(state.references?.domains) &&
      Object.entries(state.references).every(([kind, rows]) => Array.isArray(rows) &&
        (rows.length === 0 || (production && kind === 'domains' && rows.length === 1 && rows[0]?.hostname === 'nntune.com'))) &&
      (!references || isDeepStrictEqual(references, state.references)), 'Maintenance Worker identity or exposure differs');
    references ??= state.references;
    const rows = result?.deployments;
    requireMatch(Array.isArray(rows) && rows.length > 0 && rows.every((row, i) => UUID.test(row?.id ?? '') &&
      Number.isFinite(Date.parse(row.created_on)) && (!i || Date.parse(rows[i - 1].created_on) > Date.parse(row.created_on))),
    'Maintenance deployment history unavailable or ambiguous');
    return rows;
  }
  function versionOf(row) {
    const version = row?.versions?.[0]?.version_id;
    requireMatch(UUID.test(version ?? '') && row.versions.length === 1 &&
      row.versions[0].percentage === 100, 'Maintenance deployment is not a single 100% allocation');
    return version;
  }
  async function verifyVersion(version, bytes, tag) {
    const { result } = await api(`${pinned}/versions/${version}?include=modules`);
    requireMatch(result?.id === version && result.main_module === 'worker.mjs' && result.modules?.length === 1 &&
      result.modules[0]?.name === 'worker.mjs' && result.modules[0].content_base64 === bytes.toString('base64') &&
      (!tag || result.annotations?.['workers/tag'] === tag) &&
      await bindingFreeVersion(result, async () => (await api(`${script}/versions/${version}`)).result),
    'Maintenance module or bindings differ');
  }
  const marker = `Maintenance release ${sha}`;
  async function move(from, version, annotation) {
    requireMatch((await history())[0].id === from.id, 'Active deployment moved before write');
    // Cloudflare has no compare-and-set. This lane must be the sole writer.
    // Read back after an ambiguous acknowledgement and never retry the POST.
    const response = await api(script + '/deployments', 'POST', {
      strategy: 'percentage', versions: allocation(version), annotations: { 'workers/message': annotation },
    }).catch(() => null);
    const [active, prior] = await history();
    requireMatch(active.id !== from.id && prior?.id === from.id && versionOf(active) === version &&
      active.annotations?.['workers/message'] === annotation && (!response || response.result?.id === active.id),
    'Maintenance write unresolved; reconcile provider deployments and audit before retry');
    return active;
  }
  async function restore(source, target) {
    const [active, prior] = await history();
    requireMatch(active.id === source && prior?.id === target &&
      active.annotations?.['workers/message'] === marker, 'Maintenance rollback source differs');
    await verifyVersion(versionOf(active), code, sha);
    const restored = await move(active, versionOf(prior), `Rollback ${marker}`);
    return { deployment: restored.id, version: versionOf(restored) };
  }

  if (mode === 'rollback') return restore(liveId, baseId);
  const [active] = await history();

  const baseline = versionOf(active);
  if (production) {
    requireMatch(active.id === baseId, 'Maintenance baseline moved');
    await verifyProductionAccessDenial(origin);
  } else {
    await verifyVersion(baseline, seed);
  }
  const { result: uploaded } = await api(pinned + '/versions?deploy=false', 'POST', {
    main_module: 'worker.mjs', compatibility_date: '2026-10-01', bindings: [],
    annotations: { 'workers/tag': sha, 'workers/message': marker },
    modules: [{ name: 'worker.mjs', content_type: 'application/javascript+module', content_base64: code.toString('base64') }],
  });
  requireMatch(UUID.test(uploaded?.id ?? '') && uploaded.id !== baseline, 'Maintenance upload did not return a new version');
  await verifyVersion(uploaded.id, code, sha);
  const deployed = await move(active, uploaded.id, marker);
  try {
    await probe(origin, styled);
  } catch {
    // Roll back only the deployment this run confirmed, then leave the run red.
    await restore(deployed.id, active.id);
    throw new Error('Maintenance probe failed; the prior allocation was restored');
  }
  let restored;
  if (!production) {
    restored = await restore(deployed.id, active.id);
    await verifyVersion(restored.version, seed);
    await probe(origin, false);
  }
  return { deployment: deployed.id, version: uploaded.id, baseline: active.id, restored, module };
}

if (import.meta.main) {
  try {
    const mode = process.argv[2];
    const access = mode === 'deploy' ? productionSmokeAccess(process.env) : null;
    const headers = access && { 'CF-Access-Client-Id': access.id, 'CF-Access-Client-Secret': access.secret };
    const result = await release(mode, process.env, readFileSync(process.argv[3]),
      cloudflare(process.env.CLOUDFLARE_API_TOKEN), async (origin, styled) => {
        if (mode === 'deploy') await verifyProductionAccessDenial(origin);
        for (let attempt = 0; attempt < 5; attempt += 1) {
          if (await verifyResponse(origin, styled, headers).then(() => true, () => false)) return;
          await delay(3000);
        }
        throw new Error('Maintenance probes did not pass');
      });
    console.log(JSON.stringify(result));
    if (result.module && process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, `module=${result.module}\n`);
  } catch (error) {
    console.error(`::error::Maintenance release failed. ${error.message}`);
    process.exitCode = 1;
  }
}
