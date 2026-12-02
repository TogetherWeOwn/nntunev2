import assert from 'node:assert/strict';
import { test } from 'node:test';
import { runSmokePair } from './production-private-smoke.mjs';

const id = value => `${value.repeat(8)}-1111-4111-8111-111111111111`;
const account = '1'.repeat(32);
const sha = '2'.repeat(40);
const scope = '3'.repeat(32);
const apiVersion = id('a'), streamVersion = id('b');
const apiBase = id('c'), streamBase = id('d');
const plain = (name, text) => ({ name, text, type: 'plain_text' });
const secret = name => ({ name, type: 'secret_text' });
const service = (name, value) => ({ name, service: value, type: 'service' });

function provider() {
  const api = 'nntune-api', stream = 'nntune-stream';
  const live = { [api]: apiBase, [stream]: streamBase };
  const changes = [];
  const off = [plain('PRIVATE_PLAYBACK_ENABLED', 'false'), plain('BUILD_SHA', sha)];
  const arm = [plain('PRIVATE_PLAYBACK_ENABLED', 'true'), plain('ENVIRONMENT', 'production'),
    secret('PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT'), plain('PRIVATE_PLAYBACK_S3_BUCKET', 'nntune-prod-smoke'),
    plain('PRIVATE_PRODUCTION_SMOKE_SCOPE', scope), plain('BUILD_SHA', sha)];
  const bindings = {
    [apiBase]: off, [streamBase]: off,
    [apiVersion]: [...arm, service('STREAM', stream), plain('INVITES_REQUIRED', 'true'),
      plain('PRIVATE_TRIAL_UPLOAD_ENABLED', 'true'), secret('PRIVATE_TRIAL_UPLOAD_TARGET'), secret('PRIVATE_LISTENING_COHORT'),
      secret('PRIVATE_TRIAL_APP_DB_ROLE'), { name: 'PRIVATE_TRIAL_APP_DB', type: 'hyperdrive' }],
    [streamVersion]: [...arm, service('API', api), plain('PRIVATE_PLAYBACK_READ_OBSERVATION', 'synthetic')],
  };
  const readback = name => ({
    id: live[name], strategy: 'percentage', versions: [{ version_id: live[name], percentage: 100 }],
  });
  const retired = new Set();
  return { changes, mock: async (path, method, body) => {
    if (path.includes('/workers/workers?')) return { result: [{ name: api, id: account }, { name: stream, id: account }] };
    if (path.includes('/workers/workers/')) {
      const version = path.split('/').at(-1);
      if (method === 'DELETE') retired.add(version);
      return retired.has(version) ? null : { result: { id: version } };
    }
    const [, name, resource, version] = path.match(/\/scripts\/([^/]+)\/([^/]+)(?:\/([^/]+))?$/);
    if (resource === 'subdomain') return { result: { enabled: false, previews_enabled: false } };
    if (resource === 'versions') return { result: { id: version, resources: { bindings: bindings[version] } } };
    if (method === 'POST') {
      live[name] = body.versions[0].version_id;
      changes.push(live[name]);
      return { result: readback(name) };
    }
    return { result: { deployments: [readback(name)] } };
  } };
}

test('production smoke disarms API and Stream before cleanup on success, failure and cancellation', async () => {
  for (const result of ['success', 'failure', 'cancel']) {
    const { mock, changes } = provider();
    const cancel = new AbortController();
    const action = runSmokePair(mock, { account, sha, scope, apiVersion, streamVersion, apiBaseline: apiBase, streamBaseline: streamBase }, {
      measure: async ({ signal }) => {
        assert.deepEqual(changes, [streamVersion, apiVersion]);
        if (result === 'failure') throw new Error('injected smoke failure');
        if (result === 'cancel') cancel.abort();
        signal.throwIfAborted();
      },
      cleanup: async () => { assert.deepEqual(changes, [streamVersion, apiVersion, apiBase, streamBase]); },
    }, cancel.signal);
    if (result === 'success') await action;
    else await assert.rejects(action, result === 'cancel' ? /aborted/ : /injected smoke failure/);
  }
});
