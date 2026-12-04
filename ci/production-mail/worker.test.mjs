import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import worker from './worker.mjs';
import { fenceReplacement, finishPublish, prepare, relayConfig, restoreRefresh, setObservability, verifyReplacement } from './release.mjs';

const bearer = 'a'.repeat(64);
const owner = 'owner@example.invalid';
const sha = '1'.repeat(40);
const token = 'A'.repeat(43);
const payload = { to: owner, token, magic_link: 'https://nntune.com/auth/magic?token=' + token };

function request(path = '/send', { method = 'POST', auth = bearer, body = payload } = {}) {
  const headers = { 'Content-Type': 'application/json' };
  if (auth) headers.Authorization = 'Bearer ' + auth;
  return new Request('https://relay.example.invalid' + path, {
    method, headers, ...(method === 'POST' ? { body: JSON.stringify(body) } : {}),
  });
}

test('only an authenticated owner request delivers the exact sign-in message', async () => {
  const sent = [];
  const env = {
    MAIL_RELAY_RECIPIENT: owner, MAIL_RELAY_BEARER: bearer, BUILD_SHA: sha,
    EMAIL: { async send(message) { sent.push(message); return { messageId: 'synthetic' }; } },
  };
  for (const [options, status] of [
    [{ auth: '' }, 401],
    [{ auth: 'b'.repeat(64) }, 401],
    [{ body: { ...payload, to: 'outsider@example.invalid' } }, 403],
    [{ body: { ...payload, magic_link: 'https://elsewhere.invalid/auth/magic?token=' + token } }, 400],
    [{ body: { ...payload, token: 'B'.repeat(43) } }, 400],
    [{ body: { ...payload, to: 'x'.repeat(1500) } }, 400],
    [{ method: 'GET' }, 405],
  ]) {
    assert.equal((await worker.fetch(request('/send', options), env)).status, status);
  }
  assert.equal((await worker.fetch(request('/send?token=forbidden'), env)).status, 404);
  assert.equal(sent.length, 0);

  const response = await worker.fetch(request(), env);
  assert.equal(response.status, 204);
  assert.equal(response.headers.get('cache-control'), 'no-store');
  assert.deepEqual(sent, [{
    from: 'sign-in@notify.nntune.com', to: owner, subject: 'Sign in to NNTune',
    text: `Sign in using this link:\n${payload.magic_link}\n\nOr enter this code in NNTune:\n${token}\n`,
  }]);
});

test('health is authenticated and staging has no send path', async () => {
  const env = { MAIL_RELAY_RECIPIENT: owner, MAIL_RELAY_BEARER: bearer, BUILD_SHA: sha };
  let response = await worker.fetch(request('/healthz', { method: 'GET', auth: '' }), env);
  assert.equal(response.status, 401);
  assert.equal(response.headers.get('x-build-sha'), null);
  response = await worker.fetch(request('/healthz', { method: 'GET' }), env);
  assert.equal(response.status, 204);
  assert.equal(response.headers.get('x-build-sha'), sha);
  assert.equal(response.headers.get('x-mail-binding'), 'absent');
  assert.equal((await worker.fetch(request(), env)).status, 503);
  env.EMAIL = { async send() { throw new Error('synthetic provider refusal'); } };
  response = await worker.fetch(request(), env);
  assert.equal(response.status, 502);
  assert.deepEqual(await response.json(), { request_id: response.headers.get('x-request-id') });
});

test('relay health and denials return the reference logged for that request', async t => {
  const log = t.mock.method(console, 'log', () => {});
  const env = { MAIL_RELAY_BEARER: bearer, BUILD_SHA: sha };
  const success = await worker.fetch(request('/healthz', { method: 'GET' }), env);
  const denied = await worker.fetch(request('/send?token=synthetic-secret', { auth: '' }), env);
  const head = await worker.fetch(request('/healthz', { method: 'HEAD', auth: '' }), env);
  const refs = [success, denied, head].map(response => response.headers.get('x-request-id'));
  assert.equal(new Set(refs).size, 3);
  assert.ok(refs.every(id => /^[a-f0-9]{16}$/.test(id)));
  assert.equal(success.status, 204);
  assert.equal(success.body, null);
  assert.equal(denied.status, 404);
  assert.deepEqual(await denied.json(), { request_id: refs[1] });
  assert.equal(head.status, 401);
  assert.equal(head.body, null);
  const records = log.mock.calls.map(call => call.arguments[0]);
  assert.deepEqual(records.map(record => record.fields.request_id), refs);
  assert.deepEqual(records.map(record => record.fields.route), ['/healthz', 'unknown', '/healthz']);
  assert.deepEqual(records.map(record => record.fields.status_code), [204, 404, 401]);
  assert.ok(records.every(record => record.fields.build_sha === sha && record.fields.duration_ms >= 0));
  assert.doesNotMatch(JSON.stringify(records), /synthetic-secret/);
});

test('relay deployment has distinct targets and a fixed production recipient', () => {
  const input = { account: 'a'.repeat(32), sha };
  const prod = relayConfig({ ...input, production: true, recipient: owner });
  const staging = relayConfig({ ...input, production: false, recipient: 'no-delivery@example.invalid' });
  assert.notEqual(prod.name, staging.name);
  assert.equal(prod.main, staging.main);
  assert.equal(prod.preview_urls, false);
  assert.deepEqual(prod.observability, {
    enabled: true, head_sampling_rate: 1, redact_query_string: true,
    logs: { enabled: true, head_sampling_rate: 1, invocation_logs: true, persist: true },
    traces: { enabled: true, head_sampling_rate: 1, persist: true },
  });
  assert.deepEqual(staging.observability, prod.observability);
  assert.deepEqual(prod.send_email, [{ name: 'EMAIL', destination_address: owner }]);
  assert.equal(staging.send_email, undefined);
  assert.throws(() => relayConfig({ ...input, production: false, recipient: owner }), /recipient differs/);
});

test('relay telemetry updates and restores settings on the exact live version', async () => {
  const account = 'a'.repeat(32);
  const pin = { worker_id: 'b'.repeat(32), deployment_id: '00000000-0000-4000-8000-000000000001',
    version_id: '00000000-0000-4000-8000-000000000002', build_sha: sha };
  const env = { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_MAIL_RELAY_OBSERVABILITY_PIN: JSON.stringify({ ...pin, enabled: true }) };
  const base = `/accounts/${account}/workers`;
  const path = base + '/scripts/nntune-mail-relay';
  const fixtures = new Map([
    [base + '/workers?per_page=50&page=1', [{ name: 'nntune-mail-relay', id: pin.worker_id }]],
    [path + '/subdomain', { enabled: true, previews_enabled: false }],
    [path + '/deployments', { deployments: [{ id: pin.deployment_id, strategy: 'percentage',
      versions: [{ version_id: pin.version_id, percentage: 100 }] }] }],
    [path + '/versions/' + pin.version_id, { id: pin.version_id, resources: {
      bindings: [{ name: 'BUILD_SHA', text: sha }],
    } }],
    [path + '/settings', { observability: null }],
  ]);
  const writes = [];
  let drift = false;
  const api = async (target, method = 'GET', body) => {
    if (method === 'PATCH') {
      assert.equal(target, path + '/script-settings');
      writes.push(body);
      if (!drift) fixtures.set(path + '/settings', body);
      return { result: fixtures.get(path + '/settings') };
    }
    assert.equal(method, 'GET');
    assert.ok(fixtures.has(target));
    return { result: fixtures.get(target) };
  };
  await setObservability(env, api, true);
  await assert.rejects(setObservability({
    ...env, PRODUCTION_MAIL_RELAY_OBSERVABILITY_PIN: JSON.stringify({ ...pin, worker_id: 'c'.repeat(32), enabled: true }),
  }, api, true), /Worker differs/);
  await assert.rejects(setObservability(env, api, false), /mode differs/);
  assert.deepEqual(writes, [{ observability: relayConfig({ production: true, recipient: owner, sha, account }).observability }]);
  await setObservability({
    ...env, PRODUCTION_MAIL_RELAY_OBSERVABILITY_PIN: JSON.stringify({ ...pin, enabled: false }),
  }, api, false);
  assert.deepEqual(writes.at(-1), { observability: {
    enabled: false, logs: { enabled: false, invocation_logs: false }, traces: { enabled: false },
  } });
  drift = true;
  await assert.rejects(setObservability(env, api, true), /telemetry settings differ/);
});

test('relay replacement requires the exact fenced owner-only version', async t => {
  const account = 'a'.repeat(32);
  const pin = { worker_id: 'b'.repeat(32), deployment_id: '00000000-0000-4000-8000-000000000001',
    version_id: '00000000-0000-4000-8000-000000000002', build_sha: '3'.repeat(40) };
  const worker = { name: 'nntune-mail-relay', id: pin.worker_id, references: { domains: [] } };
  const prefix = `/accounts/${account}/workers/scripts/${worker.name}`;
  const fixtures = new Map([
    [prefix + '/subdomain', { enabled: false, previews_enabled: false }],
    [prefix + '/deployments', { deployments: [{ id: pin.deployment_id, strategy: 'percentage',
      versions: [{ version_id: pin.version_id, percentage: 100 }] }] }],
    [prefix + '/versions/' + pin.version_id, { id: pin.version_id, resources: { bindings: [
      { name: 'BUILD_SHA', text: pin.build_sha },
      { name: 'MAIL_RELAY_BEARER', type: 'secret_text' },
      { name: 'MAIL_RELAY_RECIPIENT', type: 'secret_text' },
      { name: 'EMAIL', type: 'send_email', destination_address: owner },
    ] } }],
  ]);
  const api = async path => {
    assert.ok(fixtures.has(path));
    return { result: fixtures.get(path) };
  };
  const raw = JSON.stringify(pin);
  await verifyReplacement(api, account, [], '', sha, owner);
  await assert.rejects(verifyReplacement(api, account, [worker], '', sha, owner), /already exists/);
  await verifyReplacement(api, account, [worker], raw, sha, owner);
  await assert.rejects(verifyReplacement(api, account, [{ ...worker, id: 'c'.repeat(32) }], raw, sha, owner),
    /Worker differs/);
  await assert.rejects(verifyReplacement(api, account, [worker], raw, sha, 'other@example.invalid'),
    /binding identity differs/);
  await assert.rejects(verifyReplacement(api, account, [worker], raw, pin.build_sha, owner), /pin differs/);
  fixtures.get(prefix + '/subdomain').enabled = true;
  await assert.rejects(verifyReplacement(api, account, [worker], raw, sha, owner), /endpoint not pinned/);
  fixtures.set(prefix + '/settings', { observability: relayConfig({ account, sha, production: true, recipient: owner }).observability });
  assert.deepEqual(await verifyReplacement(api, account, [worker], raw, sha, owner, true), pin);
  fixtures.get(prefix + '/subdomain').previews_enabled = true;
  await assert.rejects(verifyReplacement(api, account, [worker], raw, sha, owner, true), /endpoint not pinned/);
  fixtures.get(prefix + '/subdomain').previews_enabled = false;

  await t.test('refresh rollback only restores its pinned previous version from the approved build', async () => {
    const inventory = `/accounts/${account}/workers/workers?per_page=50&page=1`;
    const deployments = prefix + '/deployments';
    const prior = fixtures.get(deployments);
    const candidate = '00000000-0000-4000-8000-000000000003';
    const replacement = structuredClone(prior);
    replacement.deployments[0].versions[0].version_id = candidate;
    const candidateVersion = structuredClone(fixtures.get(prefix + '/versions/' + pin.version_id));
    candidateVersion.id = candidate;
    fixtures.set(prefix + '/versions/' + candidate, candidateVersion);
    fixtures.set(inventory, [worker]);
    fixtures.set(deployments, replacement);
    const writes = [];
    const transport = async (target, method = 'GET', body) => {
      if (method === 'GET') return api(target);
      assert.equal(target, deployments);
      assert.equal(method, 'POST');
      writes.push(body);
      fixtures.set(deployments, prior);
      throw new Error('simulated lost response');
    };
    const env = { CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, MAIL_RELAY_RECIPIENT: owner,
      PRODUCTION_MAIL_RELAY_REFRESH: raw };
    await assert.rejects(restoreRefresh(env, transport), /binding identity differs/);
    assert.deepEqual(writes, []);
    candidateVersion.resources.bindings[0].text = sha;
    await restoreRefresh(env, transport);
    await restoreRefresh(env, transport);
    assert.deepEqual(writes, [{ strategy: 'percentage', versions: [{ version_id: pin.version_id, percentage: 100 }] }]);
  });

  await t.test('failed publish consumes the prepared intent after transient provider recovery', async t => {
    const zone = 'd'.repeat(32);
    const senderID = 'e'.repeat(32);
    const output = mkdtempSync(join(tmpdir(), 'mail-relay-test-'));
    t.after(() => rmSync(output, { recursive: true }));
    const env = {
      CLOUDFLARE_ACCOUNT_ID: account, DEPLOY_SHA: sha, RUNNER_TEMP: output, MAIL_RELAY_RECIPIENT: owner,
      MAIL_RELAY_BEARER: bearer, PRODUCTION_ZONE_ID: zone, PRODUCTION_MAIL_SENDER_ID: senderID,
      PRODUCTION_MAIL_RELAY_REPLACEMENT: raw, PUBLISH_OUTCOME: 'failure',
      CLOUDFLARE_API_TOKEN: 'synthetic',
    };
    const intent = join(output, 'mail-relay-recovery.json');
    const subdomain = prefix + '/subdomain';
    const inventory = `/accounts/${account}/workers/workers?per_page=50&page=1`;
    fixtures.set('/zones/' + zone, { id: zone, name: 'nntune.com', account: { id: account }, status: 'active' });
    fixtures.set(`/zones/${zone}/email/sending/subdomains/${senderID}`, {
      tag: senderID, name: 'notify.nntune.com', enabled: true, preview_enabled: false,
    });
    fixtures.set(`/accounts/${account}/email/routing/addresses?per_page=50&page=1`,
      [{ email: owner, verified: true }]);
    fixtures.set(`/accounts/${account}/workers/subdomain`, { subdomain: 'synthetic' });
    fixtures.set(subdomain, { enabled: false, previews_enabled: false });
    fixtures.set(inventory, [worker]);
    await prepare(env, true, api);
    assert.deepEqual(JSON.parse(readFileSync(intent)), { account, sha, workerId: pin.worker_id });
    assert.equal(statSync(intent).mode & 0o777, 0o600);

    fixtures.set(subdomain, { enabled: true, previews_enabled: false });
    const exhaustedDelays = [];
    let refusedReads = 0;
    await assert.rejects(finishPublish(env, async target => {
      assert.equal(target, inventory);
      refusedReads += 1;
      throw new Error('Cloudflare refused with HTTP 503');
    }, async delay => { exhaustedDelays.push(delay); }), /HTTP 503/);
    assert.equal(refusedReads, 4);
    assert.deepEqual(exhaustedDelays, [2_000, 6_000, 12_000]);
    assert.equal(existsSync(intent), true);

    const writes = [];
    const delays = [];
    let inventoryReads = 0;
    t.mock.method(globalThis, 'fetch', async (url, { method, body, signal }) => {
      const { pathname, search } = new URL(url);
      assert.ok(signal instanceof AbortSignal);
      assert.ok(pathname.startsWith('/client/v4/'));
      const target = pathname.slice('/client/v4'.length) + search;
      if (target === inventory) {
        inventoryReads += 1;
        if (inventoryReads === 1) return new Response('{');
        if (inventoryReads === 2) return new Response(null, { status: 503 });
        if (inventoryReads === 3) {
          return new Response(new ReadableStream({
            start(controller) { controller.error(new TypeError('synthetic interrupted body')); },
          }));
        }
      }
      if (method === 'POST') {
        assert.equal(target, subdomain);
        const flags = JSON.parse(body);
        writes.push(flags);
        fixtures.set(target, flags);
      }
      return Response.json({ success: true, errors: [], ...await api(target) });
    });
    const pause = async delay => { delays.push(delay); };
    await assert.rejects(finishPublish(env, undefined, pause), /Cloudflare result unavailable/);
    assert.equal(inventoryReads, 1);
    assert.deepEqual(delays, []);
    assert.deepEqual(writes, []);
    assert.equal(existsSync(intent), true);

    await finishPublish(env, undefined, pause);
    assert.equal(inventoryReads, 4);
    assert.deepEqual(delays, [2_000, 6_000]);
    assert.deepEqual(writes, [{ enabled: false, previews_enabled: false }]);
    assert.equal(existsSync(intent), false);

    const initialOutput = mkdtempSync(join(tmpdir(), 'mail-relay-test-'));
    t.after(() => rmSync(initialOutput, { recursive: true }));
    fixtures.set(inventory, []);
    const firstInstall = { ...env, RUNNER_TEMP: initialOutput, PRODUCTION_MAIL_RELAY_REPLACEMENT: '' };
    await prepare(firstInstall, true, api);
    assert.equal(existsSync(join(initialOutput, 'mail-relay-recovery.json')), false);
    await finishPublish(firstInstall, async () => assert.fail('Cleanup called the provider without an intent'));
  });
});

test('failed relay replacement fences only the prepared Worker and verifies the result', async () => {
  const account = 'a'.repeat(32);
  const workerId = 'b'.repeat(32);
  const rawPin = JSON.stringify({ worker_id: workerId,
    deployment_id: '00000000-0000-4000-8000-000000000001',
    version_id: '00000000-0000-4000-8000-000000000002', build_sha: '3'.repeat(40) });
  const intent = { account, sha, workerId };
  const worker = { name: 'nntune-mail-relay', id: workerId };
  const base = `/accounts/${account}/workers`;
  const path = base + '/scripts/nntune-mail-relay/subdomain';
  const disabled = { enabled: false, previews_enabled: false };
  const enabled = { enabled: true, previews_enabled: false };
  const writes = [];
  let liveWorker = worker;
  let edge = enabled;
  let applyWrite = true;
  const api = async (target, method = 'GET', body) => {
    if (method === 'POST') {
      writes.push({ target, body });
      if (applyWrite) edge = body;
      return { result: edge };
    }
    assert.equal(method, 'GET');
    if (target === base + '/workers?per_page=50&page=1') return { result: [liveWorker] };
    assert.equal(target, path);
    return { result: edge };
  };

  await assert.rejects(fenceReplacement(api, account, sha, rawPin, undefined), /intent differs/);
  await assert.rejects(fenceReplacement(api, account, sha, rawPin, { ...intent, sha: '4'.repeat(40) }),
    /intent differs/);
  liveWorker = { ...worker, id: 'c'.repeat(32) };
  await assert.rejects(fenceReplacement(api, account, sha, rawPin, intent), /Worker differs/);
  assert.deepEqual(writes, []);

  liveWorker = worker;
  await fenceReplacement(api, account, sha, rawPin, intent);
  assert.deepEqual(writes, [{ target: path, body: disabled }]);
  await fenceReplacement(api, account, sha, rawPin, intent);
  assert.equal(writes.length, 1);

  edge = enabled;
  applyWrite = false;
  await assert.rejects(fenceReplacement(api, account, sha, rawPin, intent), /could not be verified/);
  assert.deepEqual(writes[1], { target: path, body: disabled });
});
