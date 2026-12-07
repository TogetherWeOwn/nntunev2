import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { spawnSync } from 'node:child_process';
import { open, readFile, writeFile } from 'node:fs/promises';
import { finalSmokeFixture, mainSha, recoveryFixture } from './fixtures/production-worker-transport.mjs';
import { admitRecovery, intentFile, workflow } from './production-maintenance/recovery-evidence.mjs';
import { rollbackNotice } from './production-maintenance/final-smoke-rollback.mjs';
import maintenanceWorker from './production-maintenance/worker.mjs';

const checkedAt = '2026-10-01T12:00:00Z';
const now = () => Date.parse(checkedAt) + 60_000;
const version = '12345678-1234-1234-1234-123456789abc';
const fixture = { checkedAt, now, sha: 'a'.repeat(40), workerId: 'b'.repeat(32), version };

test('rollback retries read-only after the verified summary cannot be written', async (t) => {
  const { calls, custody, env, prepare, request, rows, run, temp } = finalSmokeFixture(t, fixture);
  await prepare();
  assert.equal(await run('restore'), 'Recorded maintenance allocation verified');
  assert.deepEqual(rows[0].versions, [{ version_id: version, percentage: 100 }]);
  assert.equal(calls.filter((method) => method === 'POST').length, 1);

  const checkpoint = [intentFile, 'production-final-allocation.sealed', 'production-rollback-submitted'];
  const readCheckpoint = () => Promise.all(checkpoint.map((name) => readFile(join(temp, name))));
  const before = await readCheckpoint();
  const prefix = `https://api.cloudflare.com/client/v4/accounts/${env.CLOUDFLARE_ACCOUNT_ID}/workers`;
  const worker = `${prefix}/workers/${fixture.workerId}`;
  const urls = [worker, `${worker}/versions/${version}`,
    `${prefix}/scripts/nntune-web/deployments?page=1&per_page=100`];
  const replies = [];
  for (const url of urls) {
    const response = await request(url, { method: 'GET', redirect: 'error', headers: { Authorization: 'Bearer fixture-only' } });
    replies.push([url, await response.json()]);
  }
  const preload = `
    import assert from 'node:assert/strict';
    const replies = new Map(${JSON.stringify(replies)});
    globalThis.fetch = async (url, options) => {
      assert.equal(options.method, 'GET');
      assert.ok(replies.has(url));
      const response = Response.json(replies.get(url));
      replies.delete(url);
      return response;
    };
    process.on('exit', () => assert.equal(replies.size, 0, 'Expected the complete serving readback'));
  `;
  const summary = join(temp, 'recovery-summary');
  await writeFile(summary, '');
  async function restoreTo(flags) {
    const output = await open(summary, flags);
    try {
      return spawnSync(process.execPath, ['--import', `data:text/javascript,${encodeURIComponent(preload)}`,
        'ci/production-maintenance/final-smoke-rollback.mjs', 'restore'], {
        env: { ...env, ROLLBACK_CUSTODY: JSON.stringify(custody) },
        stdio: ['ignore', output.fd, 'pipe'], encoding: 'utf8', timeout: 5_000,
      });
    } finally {
      await output.close();
    }
  }

  const failed = await restoreTo('r');
  assert.equal(failed.status, 1, failed.stderr);
  assert.equal(failed.stderr, '::error::Protected rollback check failed. Reconcile Worker, deployment, routes and provider audit before any retry.\n');
  assert.equal(await readFile(summary, 'utf8'), '');
  assert.deepEqual(await readCheckpoint(), before);

  const retry = await restoreTo('w');
  assert.equal(retry.status, 0, retry.stderr);
  assert.equal(retry.stderr, '');
  assert.equal(await readFile(summary, 'utf8'), 'Recorded maintenance allocation already verified\n');
  assert.deepEqual(await readCheckpoint(), before);
});

test('switch-off reports unavailable rollback intent for the pinned successful rollout', async (t) => {
  // The source SHA must be a main ancestor even when the Actions reads are synthetic.
  const transport = finalSmokeFixture(t, { ...fixture, sha: mainSha() });
  await transport.prepare();
  const { fresh, admitWithFakeGitHub } = recoveryFixture(t, transport, 'success');
  const allocation = structuredClone(transport.rows);
  const before = transport.calls.length;
  const unavailable = /Switch-off pending: pinned rollback intent unavailable/;
  const cases = [
    ['expired flag', (listing) => { listing.artifacts[0].expired = true; }, unavailable],
    ['expired timestamp', (listing) => { listing.artifacts[0].expires_at = '2000-01-01T00:00:00Z'; }, unavailable],
    ['absent', (listing) => { listing.total_count = 0; listing.artifacts = []; }, unavailable],
    ['wrong producer', (listing) => {
      listing.artifacts[0].expired = true;
      listing.artifacts[0].workflow_run.head_sha = 'e'.repeat(40);
    }, /Protected rollback check failed/],
    ['incomplete listing', (listing) => { listing.artifacts = []; }, /Protected rollback check failed/],
  ];
  for (const [i, [label, changeListing, expected]] of cases.entries()) {
    const env = fresh(String(13 + i));
    const result = admitWithFakeGitHub(env, changeListing);
    assert.equal(result.status, 1, label);
    assert.match(result.stderr, expected, label);
    if (expected === unavailable) {
      assert.match(result.stderr, /Read the Actions artifact metadata for the original rollout/);
    } else {
      assert.doesNotMatch(result.stderr, unavailable, label);
    }
    assert.deepEqual(readFileSync(join(env.RUNNER_TEMP, 'actions-reads'), 'utf8').trim().split('\n'), [
      'workflows/deploy-production.yml', 'runs/12/attempts/1', 'runs/12/attempts/1/jobs?per_page=100&page=1',
      'runs/12/artifacts?per_page=100&page=1',
    ], label);
    assert.equal(existsSync(join(env.RUNNER_TEMP, intentFile)), false, label);
    assert.equal(existsSync(env.GITHUB_OUTPUT), false, label);
  }
  assert.equal(transport.calls.length, before);

  const retained = fresh('18');
  const result = admitWithFakeGitHub(retained);
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(readFileSync(join(retained.RUNNER_TEMP, intentFile)), readFileSync(join(transport.temp, intentFile)));
  assert.match(readFileSync(retained.GITHUB_OUTPUT, 'utf8'), /^allow-submit=true$/m);
  await transport.run('prepare-recovery', retained);
  assert.deepEqual(transport.calls.slice(before), ['GET', 'GET', 'GET', 'GET']);
  assert.deepEqual(transport.rows, allocation);
});

test('maintenance remains active when the candidate receipt cannot identify a distinct version', async (t) => {
  const { calls, rows, versions, temp, run } = finalSmokeFixture(t, fixture);
  await run('check-seed');
  const baseline = structuredClone(rows);
  const candidate = versions[1];
  for (const id of [undefined, version]) {
    // Keep the exact attempt tag on a receipt that omits the UUID or claims the seed UUID.
    versions[1] = { ...candidate, id };
    await assert.rejects(run('record'), /Candidate tag did not resolve uniquely/);
    assert.equal(existsSync(join(temp, intentFile)), false);
    assert.deepEqual(rows, baseline);
  }
  versions[1] = candidate;
  await run('record');
  assert.equal(existsSync(join(temp, intentFile)), true);
  assert.deepEqual(rows, baseline);
  assert.ok(calls.every((method) => method === 'GET'));
});

test('interrupted recovery retries only with the sealed candidate identity', async (t) => {
  const transport = finalSmokeFixture(t, fixture);
  await transport.run('record');
  transport.shift();
  const { enter, fresh } = recoveryFixture(t, transport, 'timed_out');
  const rollout = structuredClone(transport.rows);
  const candidate = transport.versions[1];
  const interrupted = fresh('13');
  transport.fail.nextRead = true;
  await assert.rejects(enter(interrupted), /Recorded candidate version: Cloudflare request/);
  assert.equal(existsSync(join(interrupted.RUNNER_TEMP, 'production-final-allocation.sealed')), false);

  const driftedReceipts = [
    { ...candidate, id: transport.id(9) },
    { ...candidate, annotations: { 'workers/tag': `${fixture.sha}-11-1` } },
    { ...candidate, annotations: {} },
  ];
  for (const [i, receipt] of driftedReceipts.entries()) {
    transport.versions[1] = receipt;
    const attempt = fresh(String(14 + i));
    await assert.rejects(enter(attempt), /Candidate version drifted/);
    assert.equal(existsSync(join(attempt.RUNNER_TEMP, 'production-final-allocation.sealed')), false);
    assert.deepEqual(transport.rows, rollout);
  }
  assert.ok(transport.calls.every((method) => method === 'GET'));

  transport.versions[1] = candidate;
  assert.equal(await enter(fresh('17')), 'Recorded maintenance allocation verified');
  assert.deepEqual(transport.rows[0].versions, [{ version_id: version, percentage: 100 }]);
  assert.deepEqual(transport.rows.slice(1), rollout);
  assert.equal(await enter(fresh('18')), 'Recorded maintenance allocation already verified');
  assert.equal(transport.calls.filter((method) => method === 'POST').length, 1);
});

test('switch-off stays pending before restore when the pinned maintenance module differs', async (t) => {
  const transport = finalSmokeFixture(t, fixture);
  await transport.run('record');
  transport.shift();
  const { evidence, fresh } = recoveryFixture(t, transport, 'success');
  const env = fresh('13');
  admitRecovery(env, evidence);
  const altered = Buffer.from('export default { fetch: () => new Response(null, { status: 200 }) };\n');
  transport.seed.modules[0].content_base64 = altered.toString('base64');
  const observed = createHash('sha256').update(altered).digest('hex');
  const recorded = transport.custody.maintenance.module_sha256;

  const error = await transport.run('prepare-recovery', env)
    .then(() => assert.fail('Recovery preparation reported success'), (e) => e);
  assert.equal(rollbackNotice('prepare-recovery', error), `::error::Switch-off pending: pinned maintenance module SHA-256 ${observed} ` +
    `differs from the rollback receipt ${recorded}. This run submitted no restore. Keep the writer freeze and ` +
    'reconcile the pinned maintenance version and provider audit read-only.');
  assert.equal(transport.calls.at(-1), 'GET');
  assert.equal(transport.calls.includes('POST'), false);
});

test('switch-off stays pending when the restored maintenance module differs from the rollback receipt', async (t) => {
  const transport = finalSmokeFixture(t, fixture);
  await transport.run('record');
  transport.shift();
  const { evidence, fresh } = recoveryFixture(t, transport, 'success');
  const env = fresh('13');
  admitRecovery(env, evidence);
  await transport.run('prepare-recovery', env);
  // The provider now serves other content under the pinned maintenance version.
  const altered = Buffer.from('export default { fetch: () => new Response(null, { status: 200 }) };\n');
  transport.seed.modules[0].content_base64 = altered.toString('base64');
  const restored = createHash('sha256').update(altered).digest('hex');
  const recorded = transport.custody.maintenance.module_sha256;
  assert.notEqual(restored, recorded);

  const error = await transport.run('recover', { ...env, CLAIM_VERIFIED: 'true' })
    .then(() => assert.fail('Recovery reported success'), (e) => e);
  assert.equal(rollbackNotice('recover', error), `::error::Switch-off pending: restored maintenance module SHA-256 ${restored} ` +
    `differs from the rollback receipt ${recorded}. Keep the writer freeze and reconcile the pinned maintenance version ` +
    'and provider audit read-only.');
  assert.deepEqual(transport.rows[0].versions, [{ version_id: version, percentage: 100 }]);
  assert.deepEqual(transport.calls.slice(-3), ['POST', 'GET', 'GET']);
});

test('operator switch-off requires complete readback of the pinned maintenance allocation', async (t) => {
  const cases = [
    { name: 'all traffic serves the pinned maintenance version' },
    {
      name: 'the pinned maintenance version is reported under a different deployment ID',
      changeReadback(history) {
        history.result.deployments[0].id = '00000000-0000-0000-0000-000000000006';
      },
      refusal: /Restore result unresolved/,
    },
    {
      name: 'the acknowledged deployment serves a different version',
      changeReadback(history, candidate) {
        history.result.deployments[0].versions = [{ version_id: candidate, percentage: 100 }];
      },
      refusal: /Restore result unresolved/,
    },
    {
      name: 'the candidate still receives some traffic',
      changeReadback(history, candidate) {
        const { versions } = history.result.deployments[0];
        versions[0].percentage = 95;
        versions.push({ version_id: candidate, percentage: 5 });
      },
      refusal: /Restore result unresolved/,
    },
    {
      name: 'the only reported version has an incomplete allocation',
      changeReadback(history) {
        history.result.deployments[0].versions[0].percentage = 95;
      },
      refusal: /Restore result unresolved/,
    },
    {
      name: 'the deployment history readback is incomplete',
      changeReadback(history) {
        history.result_info.total_count += 1;
      },
      refusal: /deployments on a complete first page/,
    },
  ];

  for (const { name, changeReadback, refusal } of cases) {
    await t.test(name, async (t) => {
      const transport = finalSmokeFixture(t, {
        ...fixture,
        deploymentReadback(receipt) {
          const history = structuredClone(receipt);
          changeReadback?.(history, transport.candidate);
          return history;
        },
      });
      await transport.run('record');
      transport.shift();
      const { candidate } = transport;
      assert.deepEqual(transport.rows[0].versions, [{ version_id: candidate, percentage: 100 }]);

      const { enter, fresh } = recoveryFixture(t, transport, 'success');
      const result = enter(fresh('13'));
      if (refusal) await assert.rejects(result, refusal);
      else assert.equal(await result, 'Recorded maintenance allocation verified');

      assert.deepEqual(transport.rows[0].versions, [
        { version_id: transport.custody.maintenance.version, percentage: 100 },
      ]);
      assert.equal(transport.calls.filter((method) => method === 'POST').length, 1);
      assert.deepEqual(transport.calls.slice(-4), ['POST', 'GET', 'GET', 'GET']);
    });
  }
});

test('operator switch-off resumes read-only after incomplete deployment history', async (t) => {
  let incompleteHistory = true;
  const transport = finalSmokeFixture(t, {
    ...fixture,
    deploymentReadback(receipt) {
      if (incompleteHistory) receipt.result_info.total_count += 1;
      return receipt;
    },
  });
  await transport.run('record');
  transport.shift();
  const rollout = structuredClone(transport.rows);
  const { enter, fresh } = recoveryFixture(t, transport, 'success');
  const incomplete = /deployments on a complete first page/;
  await assert.rejects(enter(fresh('13')), incomplete);
  const { calls, rows } = transport;
  assert.deepEqual(calls.slice(calls.indexOf('POST')), ['POST', 'GET', 'GET', 'GET']);
  assert.deepEqual(rows[0].versions, [{ version_id: version, percentage: 100 }]);
  assert.deepEqual(rows.slice(1), rollout);
  const restoredHistory = structuredClone(rows);

  const pending = fresh('14');
  let before = calls.length;
  await assert.rejects(enter(pending), incomplete);
  assert.match(readFileSync(pending.GITHUB_OUTPUT, 'utf8'), /^allow-submit=false$/m);
  assert.deepEqual(calls.slice(before), ['GET', 'GET', 'GET', 'GET']);
  assert.deepEqual(rows, restoredHistory);

  incompleteHistory = false;
  const resume = fresh('15');
  before = calls.length;
  assert.equal(await enter(resume), 'Recorded maintenance allocation already verified');
  assert.match(readFileSync(resume.GITHUB_OUTPUT, 'utf8'), /^allow-submit=false$/m);
  assert.deepEqual(calls.slice(before), ['GET', 'GET', 'GET', 'GET']);
  assert.deepEqual(rows, restoredHistory);
});

test('operator switch-off keeps a successful probe for an earlier maintenance deployment pending', async (t) => {
  let readEarlierDeployment = false;
  const transport = finalSmokeFixture(t, {
    ...fixture,
    deploymentReadback(receipt) {
      if (!readEarlierDeployment) return receipt;
      // Return the complete history as it appeared before the candidate rollout.
      return { ...receipt, result: { deployments: [precedingMaintenance] },
        result_info: { page: 1, total_count: 1, count: 1 } };
    },
  });
  await transport.run('record');
  const [precedingMaintenance] = transport.rows;
  const { enter, fresh } = recoveryFixture(t, transport, 'success');
  const selected = fresh('13');

  const url = `https://api.cloudflare.com/client/v4/accounts/${selected.CLOUDFLARE_ACCOUNT_ID}/workers/scripts/nntune-web/deployments?page=1&per_page=100`;
  async function readDeploymentHistory() {
    const response = await transport.request(url, { method: 'GET', redirect: 'error',
      headers: { Authorization: `Bearer ${selected.CLOUDFLARE_API_TOKEN}` } });
    assert.equal(response.ok, true);
    const { success, result } = await response.json();
    assert.equal(success, true);
    return result.deployments;
  }

  transport.shift();
  const rollout = await readDeploymentHistory();
  assert.equal(await enter(selected), 'Recorded maintenance allocation verified');
  const [restoredDeployment, ...precedingRollout] = await readDeploymentHistory();
  assert.match(restoredDeployment.annotations['workers/message'], /^First-release maintenance recovery [a-f0-9]{32}$/);
  assert.deepEqual(precedingRollout, rollout);
  assert.notEqual(precedingMaintenance.id, restoredDeployment.id);
  assert.deepEqual(precedingMaintenance.versions, restoredDeployment.versions);

  // The probe reports status and headers. Its deployment ID comes from the
  // accompanying provider readback, using the same field as the recovery job.
  async function verifyProbe() {
    const health = await maintenanceWorker.fetch(new Request(`https://${selected.DOMAIN}`));
    assert.equal(health.status, 503);
    assert.equal(health.headers.get('cache-control'), 'no-store');
    assert.equal(health.headers.get('x-robots-tag'), 'noindex');
    const [serving] = await readDeploymentHistory();
    assert.deepEqual(serving.versions, restoredDeployment.versions);
    return serving.id === restoredDeployment.id ? 'complete' : 'pending';
  }

  const writes = transport.calls.filter((method) => method === 'POST').length;
  const before = transport.calls.length;
  readEarlierDeployment = true;
  assert.equal(await verifyProbe(), 'pending');
  readEarlierDeployment = false;
  assert.equal(await verifyProbe(), 'complete');
  assert.equal(writes, 1);
  assert.deepEqual(transport.calls.slice(before), ['GET', 'GET']);

  const guide = readFileSync(new URL('../docs/first-private-music-launch.md', import.meta.url), 'utf8');
  const verification = guide.split('\n## Switch off and verify\n')[1]?.split('\n## ')[0];
  assert.match(verification, /From the pinned Worker's deployment history, record the ID of the deployment\s+whose recovery marker and preceding rollout history match the selected\s+recovery attempt\./);
  assert.match(verification, /Match the serving deployment ID from the provider readback accompanying\s+the probe to that recorded ID\./);
  assert.match(verification, /If the IDs differ, keep switch-off \*\*Pending\*\* and the writer freeze\s+in place\. Repeat the authorized maintenance readback for the recorded\s+recovery deployment\./);
});

test('a truncated rollback intent download leaves recovery pending', async (t) => {
  const transport = finalSmokeFixture(t, fixture);
  await transport.prepare();
  const { calls, rows, run, temp } = transport;
  const { fresh, evidence } = recoveryFixture(t, transport, 'success');
  const rollout = structuredClone(rows);
  const original = readFileSync(join(temp, intentFile));
  const before = calls.length;

  const pending = fresh('13');
  assert.throws(() => admitRecovery(pending, (repo) => {
    const source = evidence(repo);
    return {
      ...source,
      artifactFor(producer, name) {
        const { artifact, archive } = source.artifactFor(producer, name);
        return { artifact, archive: archive.subarray(0, archive.length - 1) };
      },
    };
  }), /Sealed intent archive digest mismatch/);
  assert.deepEqual(readdirSync(pending.RUNNER_TEMP), []);
  assert.deepEqual(calls.slice(before), []);
  assert.deepEqual(rows, rollout);
  assert.deepEqual(readFileSync(join(temp, intentFile)), original);

  const complete = fresh('14');
  admitRecovery(complete, evidence);
  assert.deepEqual(readFileSync(join(complete.RUNNER_TEMP, intentFile)), original);
  assert.match(readFileSync(complete.GITHUB_OUTPUT, 'utf8'), /^allow-submit=true$/m);
  await run('prepare-recovery', complete);
  assert.ok(existsSync(join(complete.RUNNER_TEMP, 'production-final-allocation.sealed')));
  assert.deepEqual(calls.slice(before), ['GET', 'GET', 'GET', 'GET']);
  assert.deepEqual(rows, rollout);
});

test('switch-off preflight refuses missing or corrupted maintenance checksums and module payloads before restore', async (t) => {
  const transport = finalSmokeFixture(t, fixture);
  await transport.run('record');
  transport.shift();
  const { evidence, fresh } = recoveryFixture(t, transport, 'success');
  const env = fresh('13');
  admitRecovery(env, evidence);
  const allocation = join(env.RUNNER_TEMP, 'production-final-allocation.sealed');
  const rollout = structuredClone(transport.rows);
  const before = transport.calls.length;
  const validDigest = transport.custody.maintenance.module_sha256;

  for (const [label, badDigest] of [
    ['missing module_sha256', undefined],
    ['empty module_sha256', ''],
    ['truncated module_sha256', validDigest.slice(0, 63)],
    ['non-hex module_sha256', 'z'.repeat(64)],
  ]) {
    const badCustody = { ...transport.custody, maintenance: { ...transport.custody.maintenance, module_sha256: badDigest } };
    await assert.rejects(
      transport.run('prepare-recovery', { ...env, ROLLBACK_CUSTODY: JSON.stringify(badCustody) }),
      /Missing or mismatched production rollback custody/,
      label,
    );
    assert.equal(existsSync(allocation), false, label);
    assert.deepEqual(transport.calls.slice(before), [], label);
    assert.deepEqual(transport.rows, rollout);
  }

  const originalMain = transport.seed.main_module;
  const originalModules = structuredClone(transport.seed.modules);
  const corruptedPayloads = [
    ['missing modules array', { modules: undefined }],
    ['empty modules array', { modules: [] }],
    ['extra module attached', { modules: [originalModules[0], { ...originalModules[0], name: 'extra.mjs' }] }],
    ['wrong main_module name', { main_module: 'other.mjs' }],
    ['wrong module entry name', { modules: [{ ...originalModules[0], name: 'other.mjs' }] }],
    ['non-canonical base64 content', { modules: [{ ...originalModules[0], content_base64: 'not-canonical-base64!!!' }] }],
    ['unpadded base64 content', { modules: [{ ...originalModules[0], content_base64: 'Zm9' }] }],
  ];
  for (const [label, mutation] of corruptedPayloads) {
    Object.assign(transport.seed, { main_module: originalMain, modules: structuredClone(originalModules) }, mutation);
    await assert.rejects(transport.run('prepare-recovery', env), /Maintenance version drifted/, label);
    assert.equal(existsSync(allocation), false, label);
    assert.equal(transport.calls.includes('POST'), false, label);
    assert.deepEqual(transport.rows, rollout);
  }

  Object.assign(transport.seed, { main_module: originalMain, modules: originalModules });
  await transport.run('prepare-recovery', env);
  assert.equal(existsSync(allocation), true);
  assert.equal(transport.calls.includes('POST'), false);
  assert.deepEqual(transport.rows, rollout);
});
