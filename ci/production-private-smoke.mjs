import { API, HEX, SHA, UUID, listing, requireMatch, serving } from './production-first-launch-provider.mjs';

const STREAM = 'nntune-stream';
const SCOPE = 'PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT';
const TRIAL_DATABASES = ['APP', 'UPLOAD', 'AUTH', 'PUBLISH', 'ENROLL'];

async function version(api, live, id, label) {
  const { result } = await api(live.path + '/versions/' + id);
  const bindings = result?.resources?.bindings;
  requireMatch(result?.id === id && Array.isArray(bindings), 'Unconfirmed ' + label + ' version');
  const byName = new Map(bindings.map(row => [row.name, row]));
  requireMatch(byName.size === bindings.length, 'Ambiguous ' + label + ' version bindings');
  return byName;
}

async function allocate(api, live, id, { restore = false } = {}) {
  const path = live.path + '/deployments';
  const { result } = await api(restore ? path + '?force=true' : path, 'POST', {
    strategy: 'percentage', versions: [{ version_id: id, percentage: 100 }],
  });
  requireMatch(UUID.test(result?.id), 'Smoke allocation response unavailable');
  const { result: history } = await api(live.path + '/deployments');
  const active = history?.deployments?.[0];
  requireMatch(active?.id === result.id && active.strategy === 'percentage' &&
    active.versions?.length === 1 && active.versions[0].version_id === id &&
    active.versions[0].percentage === 100, 'Smoke allocation readback differs');
  return result.id;
}

function ownedArm(bindings, plan, name, id) {
  const companion = bindings.get('PRIVATE_TRIAL_COMPANION_UPLOAD');
  return bindings.get('BUILD_SHA')?.text === plan.sha &&
    bindings.get('PRIVATE_PRODUCTION_SMOKE_SCOPE')?.text === plan.scope &&
    bindings.get('ENVIRONMENT')?.text === 'production' &&
    bindings.get(SCOPE)?.type === 'secret_text' &&
    bindings.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'true' &&
    bindings.get('PRIVATE_PLAYBACK_S3_BUCKET')?.text === 'nntune-prod-smoke' &&
    (name === API && id === plan.companionApiVersion ? companion?.text === 'true' : !companion);
}

function restingVersion(bindings, sha) {
  return bindings.get('BUILD_SHA')?.text === sha &&
    bindings.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'false' &&
    !bindings.has(SCOPE) && !bindings.has('PRIVATE_PRODUCTION_SMOKE_SCOPE');
}

async function restore(api, plan, pair) {
  const { account } = plan;
  const failures = [];
  for (const [name, baseline, armed] of pair) {
    try {
      const current = await serving(api, account, name);
      const resting = await version(api, current, baseline.version, 'resting rollback target');
      requireMatch(restingVersion(resting, baseline.sha), 'Smoke rollback target is not the pinned resting version');
      if (current.version === baseline.version) continue;
      requireMatch(armed.includes(current.version), 'Newer deployment blocks smoke rollback');
      requireMatch(ownedArm(await version(api, current, current.version, 'active smoke'), plan, name, current.version),
        'Active version does not belong to this smoke');
      // Cloudflare requires force when a rollback crosses changed secret bindings.
      await allocate(api, current, baseline.version, { restore: true });
    } catch (error) {
      failures.push(error);
    }
  }
  requireMatch(!failures.length, 'Unconfirmed paired smoke disarm');
  const workers = await listing(api, `/accounts/${account}/workers/workers`);
  const retirement = [];
  for (const [name, baseline, armed] of pair) {
    const matches = workers.filter(worker => worker.name === name);
    requireMatch(matches.length === 1 && HEX.test(matches[0].id) && !armed.includes(baseline.version),
      'Unknown retirement target');
    for (const id of armed) {
      const path = `/accounts/${account}/workers/workers/${matches[0].id}/versions/${id}`;
      const observed = await api(path, 'GET', undefined, true);
      if (observed === null) continue;
      const live = { path: `/accounts/${account}/workers/scripts/${name}` };
      requireMatch(observed.result?.id === id &&
        ownedArm(await version(api, live, id, 'retirement target'), plan, name, id),
      'Retirement target does not belong to this smoke');
      // Cloudflare refuses to delete a version that a past deployment still references (409, code 10339).
      retirement.push({ path, live, deployments: await armDeployments(api, live, baseline.version, id) });
    }
  }
  for (const { path, live, deployments } of retirement) {
    for (const deployment of deployments) {
      const exact = `${live.path}/deployments/${deployment}`;
      await retire(api, exact, async () => await api(exact, 'GET', undefined, true) === null,
        'Smoke deployment still exists');
    }
    await retire(api, path, async () => await api(path, 'GET', undefined, true) === null, 'Smoke version still exists');
  }
}

async function deploymentHistory(api, live) {
  const rows = [];
  let pages;
  for (let page = 1; page <= 50; page += 1) {
    const { result, result_info: info } = await api(`${live.path}/deployments?page=${page}`);
    requireMatch(Array.isArray(result?.deployments), 'Deployment history unavailable');
    rows.push(...result.deployments);
    pages ??= info?.total_pages;
    requireMatch(info?.page === page && Number.isSafeInteger(pages) && info.total_pages === pages && pages >= page,
      'Deployment history page differs');
    if (page === pages) return rows;
  }
  throw new Error('Deployment history incomplete');
}

async function armDeployments(api, live, baseline, id) {
  const rows = await deploymentHistory(api, live);
  const ids = rows.map(row => row?.id);
  requireMatch(ids.every(value => typeof value === 'string' && UUID.test(value)) && new Set(ids).size === ids.length,
    'Deployment history identity differs');
  // Each row must allocate exactly 100% across distinct versions, so no arm reference can hide in the remainder.
  requireMatch(rows.every(row => Array.isArray(row.versions) && row.versions.length > 0 &&
    row.versions.every(entry => typeof entry?.version_id === 'string' && UUID.test(entry.version_id) &&
      Number.isFinite(entry.percentage) && entry.percentage > 0 && entry.percentage <= 100) &&
    new Set(row.versions.map(entry => entry.version_id)).size === row.versions.length &&
    Math.abs(row.versions.reduce((total, entry) => total + entry.percentage, 0) - 100) < 1e-6),
  'Deployment history allocation differs');
  const [current, ...past] = rows;
  requireMatch(current?.versions?.length === 1 && current.versions[0].version_id === baseline &&
    current.versions[0].percentage === 100, 'Retirement no longer rests on the pinned version');
  const owned = past.filter(row => row.versions.some(entry => entry.version_id === id));
  requireMatch(owned.every(row => row.versions.length === 1 && row.versions[0].percentage === 100),
    'Smoke deployment is shared with another version');
  for (const { id: deployment } of owned) {
    const { result } = await api(`${live.path}/deployments/${deployment}`);
    requireMatch(result?.id === deployment && result.versions?.length === 1 &&
      result.versions[0].version_id === id && result.versions[0].percentage === 100,
      'Smoke deployment readback differs');
  }
  return owned.map(row => row.id);
}

async function retire(api, path, absent, reason) {
  try {
    await api(path, 'DELETE');
  } catch (error) {
    // The provider may apply the deletion even when its reply is unusable.
    if (await absent()) return;
    throw error;
  }
  requireMatch(await absent(), reason);
}

function rollbackPins({
  account, sha, scope, apiBaseline, streamBaseline, streamBaselineSha = sha, apiVersion, companionApiVersion, streamVersion,
}) {
  const ids = [apiBaseline, streamBaseline, apiVersion, companionApiVersion, streamVersion];
  requireMatch(HEX.test(account) && SHA.test(sha) && HEX.test(scope) &&
    typeof streamBaselineSha === 'string' && SHA.test(streamBaselineSha) &&
    ids.every(id => UUID.test(id)) && new Set(ids).size === ids.length,
    'Invalid shared smoke rollback pins');
  return [[API, { version: apiBaseline, sha }, [apiVersion, companionApiVersion]],
    [STREAM, { version: streamBaseline, sha: streamBaselineSha }, [streamVersion]]];
}

export async function recoverSmokePair(api, plan) {
  await restore(api, plan, rollbackPins(plan));
}

export async function runSmokePair(api, plan, { publishCompanion, measure, cleanup }, signal) {
  const { account, apiVersion, companionApiVersion, streamVersion, apiBaseline, streamBaseline } = plan;
  const pair = rollbackPins(plan);
  const [[, restingApi], [, restingStream]] = pair;
  const [baseApi, baseStream] = await Promise.all([serving(api, account, API), serving(api, account, STREAM)]);
  requireMatch(baseApi.version === apiBaseline && baseStream.version === streamBaseline, 'Smoke baseline changed');
  const [apiOff, streamOff, apiOn, companionOn, streamOn] = await Promise.all([
    version(api, baseApi, baseApi.version, 'resting API'), version(api, baseStream, baseStream.version, 'resting Stream'),
    version(api, baseApi, apiVersion, 'armed API'), version(api, baseApi, companionApiVersion, 'companion API'),
    version(api, baseStream, streamVersion, 'armed Stream'),
  ]);
  requireMatch(restingVersion(apiOff, restingApi.sha) && restingVersion(streamOff, restingStream.sha) &&
    ownedArm(apiOn, plan, API, apiVersion) && ownedArm(companionOn, plan, API, companionApiVersion) &&
    ownedArm(streamOn, plan, STREAM, streamVersion) &&
    !apiOff.has('STREAM') && [apiOn, companionOn].every(on =>
      on.get('STREAM')?.type === 'service' && on.get('STREAM').service === STREAM &&
      on.get('PRIVATE_TRIAL_UPLOAD_ENABLED')?.text === 'true' && on.has('PRIVATE_TRIAL_UPLOAD_TARGET') &&
      on.has('PRIVATE_LISTENING_COHORT') && on.get('INVITES_REQUIRED')?.text === 'true') &&
    TRIAL_DATABASES.every(name => {
      const binding = `PRIVATE_TRIAL_${name}_DB`;
      const measured = apiOn.get(binding);
      const companion = companionOn.get(binding);
      return measured?.type === 'hyperdrive' && HEX.test(measured.id) &&
        companion?.type === 'hyperdrive' && companion.id === measured.id &&
        [apiOn, companionOn].every(on => on.get(binding + '_ROLE')?.type === 'secret_text');
    }) &&
    streamOn.get('API')?.type === 'service' && streamOn.get('API').service === API &&
    streamOn.has('PRIVATE_PLAYBACK_READ_OBSERVATION'), 'Synthetic arm or resting binding readback differs');
  try {
    signal.throwIfAborted();
    const streamDeployment = await allocate(api, baseStream, streamVersion);
    signal.throwIfAborted();
    await allocate(api, baseApi, companionApiVersion);
    signal.throwIfAborted();
    await publishCompanion({ signal });
    signal.throwIfAborted();
    const apiDeployment = await allocate(api, baseApi, apiVersion);
    await measure({ apiDeployment, streamDeployment, signal });
    return { apiDeployment, streamDeployment, apiBaseline, streamBaseline };
  } finally {
    await restore(api, plan, pair);
    await cleanup();
  }
}
