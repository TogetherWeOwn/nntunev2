import { API, HEX, SHA, UUID, listing, requireMatch, serving } from './production-first-launch-provider.mjs';

const STREAM = 'nntune-stream';
const SCOPE = 'PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT';

async function version(api, live, id, label) {
  const { result } = await api(live.path + '/versions/' + id);
  const bindings = result?.resources?.bindings;
  requireMatch(result?.id === id && Array.isArray(bindings), 'Unconfirmed ' + label + ' version');
  const byName = new Map(bindings.map(row => [row.name, row]));
  requireMatch(byName.size === bindings.length, 'Ambiguous ' + label + ' version bindings');
  return byName;
}

async function allocate(api, live, id) {
  const { result } = await api(live.path + '/deployments', 'POST', {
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

async function restore(api, account, pair) {
  const failures = [];
  for (const [name, baseline, armed] of pair) {
    try {
      const current = await serving(api, account, name);
      if (current.version === baseline.version) continue;
      requireMatch(current.version === armed, 'Newer deployment blocks smoke rollback');
      await allocate(api, current, baseline.version);
    } catch (error) {
      failures.push(error);
    }
  }
  requireMatch(!failures.length, 'Unconfirmed paired smoke disarm');
  const workers = await listing(api, `/accounts/${account}/workers/workers`);
  for (const [name, baseline, armed] of pair) {
    const matches = workers.filter(worker => worker.name === name);
    requireMatch(matches.length === 1 && HEX.test(matches[0].id) && armed !== baseline.version, 'Unknown retirement target');
    const path = `/accounts/${account}/workers/workers/${matches[0].id}/versions/${armed}`;
    if (await api(path, 'GET', undefined, true)) await api(path, 'DELETE');
    requireMatch(await api(path, 'GET', undefined, true) === null, 'Smoke version still exists');
  }
}

export async function recoverSmokePair(api, plan) {
  const { account, apiBaseline, streamBaseline, apiVersion, streamVersion } = plan;
  requireMatch(HEX.test(account) && [apiBaseline, streamBaseline, apiVersion, streamVersion].every(id => UUID.test(id)),
    'Invalid shared smoke rollback pins');
  await restore(api, account, [[API, { version: apiBaseline }, apiVersion], [STREAM, { version: streamBaseline }, streamVersion]]);
}

export async function runSmokePair(api, plan, { measure, cleanup }, signal) {
  const { account, sha, scope, apiVersion, streamVersion, apiBaseline, streamBaseline } = plan;
  requireMatch(HEX.test(account) && SHA.test(sha) && HEX.test(scope) &&
    [apiVersion, streamVersion, apiBaseline, streamBaseline].every(id => UUID.test(id)),
    'Invalid production smoke identity');
  const [baseApi, baseStream] = await Promise.all([serving(api, account, API), serving(api, account, STREAM)]);
  requireMatch(baseApi.version === apiBaseline && baseStream.version === streamBaseline, 'Smoke baseline changed');
  const pair = [[API, baseApi, apiVersion], [STREAM, baseStream, streamVersion]];
  const [apiOff, streamOff, apiOn, streamOn] = await Promise.all([
    version(api, baseApi, baseApi.version, 'resting API'), version(api, baseStream, baseStream.version, 'resting Stream'),
    version(api, baseApi, apiVersion, 'armed API'), version(api, baseStream, streamVersion, 'armed Stream'),
  ]);
  requireMatch([apiOff, apiOn, streamOn, streamOff].every(version => version.get('BUILD_SHA')?.text === sha) &&
    [apiOff, streamOff].every(off => off.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'false' && !off.has(SCOPE)) &&
    [apiOn, streamOn].every(on => on.get('PRIVATE_PLAYBACK_ENABLED')?.text === 'true' &&
      on.get('ENVIRONMENT')?.text === 'production' && on.get(SCOPE)?.type === 'secret_text' &&
      on.get('PRIVATE_PRODUCTION_SMOKE_SCOPE')?.text === scope &&
      on.get('PRIVATE_PLAYBACK_S3_BUCKET')?.text === 'nntune-prod-smoke') &&
    !apiOff.has('STREAM') && apiOn.get('STREAM')?.type === 'service' && apiOn.get('STREAM').service === STREAM &&
    apiOn.get('PRIVATE_TRIAL_APP_DB')?.type === 'hyperdrive' && apiOn.has('PRIVATE_TRIAL_APP_DB_ROLE') &&
    apiOn.get('PRIVATE_TRIAL_UPLOAD_ENABLED')?.text === 'true' && apiOn.has('PRIVATE_TRIAL_UPLOAD_TARGET') &&
    apiOn.has('PRIVATE_LISTENING_COHORT') && apiOn.get('INVITES_REQUIRED')?.text === 'true' &&
    streamOn.get('API')?.type === 'service' && streamOn.get('API').service === API &&
    streamOn.has('PRIVATE_PLAYBACK_READ_OBSERVATION'), 'Synthetic arm or resting binding readback differs');
  try {
    signal.throwIfAborted();
    const streamDeployment = await allocate(api, baseStream, streamVersion);
    signal.throwIfAborted();
    const apiDeployment = await allocate(api, baseApi, apiVersion);
    await measure({ apiDeployment, streamDeployment, signal });
    return { apiDeployment, streamDeployment, apiBaseline, streamBaseline };
  } finally {
    await restore(api, account, pair);
    await cleanup();
  }
}
