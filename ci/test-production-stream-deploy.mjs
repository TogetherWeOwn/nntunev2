import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';

const script = resolve('ci/production-stream-deploy.sh');
const prior = '11111111-1111-4111-8111-111111111111';
const candidate = '22222222-2222-4222-8222-222222222222';

// Runs the script in a scratch tree whose Wrangler and readback are stubs over one "serving" file.
function run({ deployExit = 0, activates = true, readbackExit = 0, rollbackSticks = true, remaining = 5400 }) {
  const root = mkdtempSync(join(tmpdir(), 'stream-deploy-'));
  mkdirSync(join(root, 'ci/locked-wrangler'), { recursive: true });
  const serving = join(root, 'serving'), log = join(root, 'log'), secrets = join(root, 'secrets.json');
  writeFileSync(serving, prior);
  writeFileSync(log, '');
  writeFileSync(secrets, '{}');
  writeFileSync(join(root, 'ci/locked-wrangler/npx'), `#!/usr/bin/env bash
echo "wrangler $2 token=$CLOUDFLARE_API_TOKEN" >> "${log}"
if [[ "$2" == deploy ]]; then ${activates ? `echo ${candidate} > "${serving}"` : ':'}; exit ${deployExit}; fi
if [[ "$2" == rollback ]]; then ${rollbackSticks ? `echo "$3" > "${serving}"` : ':'}; fi
`, { mode: 0o755 });
  writeFileSync(join(root, 'ci/production-feature-arm.mjs'), `import { appendFileSync, readFileSync } from 'node:fs';
appendFileSync(${JSON.stringify(log)}, 'node ' + process.argv[2] + ' deploy-token=' + (process.env.DEPLOY_TOKEN ?? 'none') + '\\n');
if (process.argv[2] === 'prior-stream') console.log('STREAM_VERSION=' + readFileSync(${JSON.stringify(serving)}, 'utf8').trim());
else process.exitCode = ${readbackExit};
`);
  const result = spawnSync('bash', [script, 'arm', join(root, 'config.json'), secrets], { cwd: root, encoding: 'utf8',
    env: { PATH: process.env.PATH, DEPLOY_TOKEN: 'deploy-token', PRIOR_VERSION: prior, RUNNER_TEMP: root,
      JOB_DEADLINE: String(Math.floor(Date.now() / 1000) + remaining), STREAM_RECONCILE_INTERVAL: '0' } });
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
