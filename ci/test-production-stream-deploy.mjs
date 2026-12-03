import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';

const script = resolve('ci/production-stream-deploy.sh'), restore = resolve('ci/production-restore-prior.sh');
const prior = '11111111-1111-4111-8111-111111111111';
const candidate = '22222222-2222-4222-8222-222222222222';

// Runs the script in a scratch tree whose Wrangler and readback are stubs over one "serving" file.
function run({ deployExit = 0, activates = true, readbackExit = 0, rollbackSticks = true, remaining = 5400, worker, start = prior, extra = {} }) {
  const root = mkdtempSync(join(tmpdir(), 'stream-deploy-'));
  mkdirSync(join(root, 'ci/locked-wrangler'), { recursive: true });
  const serving = join(root, 'serving'), log = join(root, 'log'), secrets = join(root, 'secrets.json');
  writeFileSync(serving, start);
  writeFileSync(log, '');
  writeFileSync(secrets, '{}');
  writeFileSync(join(root, 'ci/locked-wrangler/npx'), `#!/usr/bin/env bash
echo "wrangler $2 token=$CLOUDFLARE_API_TOKEN" >> "${log}"
if [[ "$2" == deploy ]]; then ${activates ? `echo ${candidate} > "${serving}"` : ':'}; exit ${deployExit}; fi
if [[ "$2" == rollback ]]; then ${rollbackSticks ? `echo "$3" > "${serving}"` : ':'}; fi
`, { mode: 0o755 });
  writeFileSync(join(root, 'ci/production-feature-arm.mjs'), `import { appendFileSync, readFileSync } from 'node:fs';
appendFileSync(${JSON.stringify(log)}, 'node ' + process.argv[2] + ' deploy-token=' + (process.env.DEPLOY_TOKEN ?? 'none') + '\\n');
const field = { 'prior-stream': 'STREAM_VERSION=', prior: 'API_VERSION=' }[process.argv[2]];
if (field) console.log(field + readFileSync(${JSON.stringify(serving)}, 'utf8').trim());
else process.exitCode = ${readbackExit};
`);
  const args = worker ? [restore, worker] : [script, 'arm', join(root, 'config.json'), secrets];
  const result = spawnSync('bash', args, { cwd: root, encoding: 'utf8',
    env: { PATH: process.env.PATH, DEPLOY_TOKEN: 'deploy-token', PRIOR_VERSION: prior, RUNNER_TEMP: root,
      JOB_DEADLINE: String(Math.floor(Date.now() / 1000) + remaining), STREAM_RECONCILE_INTERVAL: '0', RECONCILE_INTERVAL: '0', ...extra } });
  const outcome = { status: result.status, out: result.stdout, log: readFileSync(log, 'utf8'),
    serving: readFileSync(serving, 'utf8').trim(), secretsLeft: existsSync(secrets) };
  rmSync(root, { recursive: true });
  return outcome;
}

test('a confirmed deploy succeeds without rollback and keeps the deploy token from readback', () => {
  const outcome = run({});
  assert.equal(outcome.status, 0);
  assert.equal(outcome.serving, candidate);
  assert.match(outcome.log, /wrangler deploy token=deploy-token/);
  assert.doesNotMatch(outcome.log, /rollback|deploy-token=deploy-token/);
  assert.equal(outcome.secretsLeft, false);
});

test('Wrangler failing after it published still restores and confirms the prior version', () => {
  for (const change of [{ deployExit: 1 }, { readbackExit: 1 }]) {
    const outcome = run(change);
    assert.equal(outcome.status, 1);
    assert.equal(outcome.serving, prior);
    assert.equal(outcome.log.match(/wrangler rollback/g).length, 1);
    assert.equal(outcome.log.match(/node prior-stream/g).length, 4);
    assert.match(outcome.out, /prior Stream version serves at 100% on three consecutive reads/);
  }
});

test('a failure that never published needs no rollback; a stuck rollback reports and stops after three', () => {
  let outcome = run({ deployExit: 1, activates: false });
  assert.equal(outcome.status, 1);
  assert.doesNotMatch(outcome.log, /rollback/);
  outcome = run({ readbackExit: 1, rollbackSticks: false });
  assert.equal(outcome.status, 1);
  assert.equal(outcome.log.match(/wrangler rollback/g).length, 3);
  assert.match(outcome.out, /not confirmed serving after reconciliation/);
});

test('too little job time refuses before anything is activated', () => {
  const outcome = run({ remaining: 2999 });
  assert.equal(outcome.status, 1);
  assert.equal(outcome.log, '');
  assert.equal(outcome.serving, prior);
});

test('after a cancelled phase, an activated candidate on either Worker is restored and confirmed', () => {
  for (const worker of ['nntune-api', 'nntune-stream']) {
    const outcome = run({ worker, start: candidate });
    assert.equal(outcome.status, 0);
    assert.equal(outcome.serving, prior);
    assert.equal(outcome.log.match(/wrangler rollback token=deploy-token/g).length, 1);
    assert.doesNotMatch(outcome.log, /deploy-token=deploy-token/);
  }
  const untouched = run({ worker: 'nntune-stream' });
  assert.equal(untouched.status, 0);
  assert.doesNotMatch(untouched.log, /rollback/);
  assert.equal(untouched.log.match(/node prior-stream/g).length, 3);
});

test('a cancelled restore stays inside its budget, and an unseeded Stream is never rolled back', () => {
  const started = Date.now();
  const stalled = run({ worker: 'nntune-stream', start: candidate, rollbackSticks: false,
    extra: { RESTORE_BUDGET: '2', RECONCILE_INTERVAL: '1' } });
  assert.equal(stalled.status, 1);
  assert.ok(Date.now() - started < 10_000);
  assert.match(stalled.out, /not confirmed serving after reconciliation/);
  const first = run({ readbackExit: 1, extra: { PRIOR_VERSION: 'absent' } });
  assert.equal(first.status, 1);
  assert.doesNotMatch(first.log, /rollback|prior-stream/);
  assert.match(first.out, /No prior version exists/);
});
