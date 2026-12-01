'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { join, resolve } = require('node:path');

module.exports = function scopedStorageKeys(t, worker, id, key) {
  const root = mkdtempSync(join(tmpdir(), 'scoped-staging-s3-'));
  t.after(() => rmSync(root, { recursive: true }));
  const configuration = '33333333-3333-4333-8333-333333333333';
  const bucket = 'nntune-staging';
  const endpoint = 'https://kofra.example.test';
  const prefix = worker === 'api' ? 'PRIVATE_TRIAL' : 'PRIVATE_PLAYBACK';
  const role = worker === 'api' ? 'RW' : 'RO';
  const dir = join(root, 'workers', worker);
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'wrangler.toml'), `[env.staging]
name = "nntune-${worker}-staging"
[env.staging.vars]
PRIVATE_PLAYBACK_ENABLED = "true"
PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS = "true"
PRIVATE_PLAYBACK_S3_CONFIGURATION = "${configuration}"
PRIVATE_PLAYBACK_S3_BUCKET = "${bucket}"
${prefix}_S3_ENDPOINT = "${endpoint}"
${prefix}_S3_REGION = "auto"
`);
  const renderer = resolve(__dirname, '../../../../.github/scripts/staging_stream_config.py');
  execFileSync('python3', ['-I', renderer, '--worker-s3-credentials', worker], {
    cwd: root,
    env: {
      PATH: process.env.PATH,
      RUNNER_TEMP: root,
      PRIVATE_PLAYBACK_STAGING_S3_CREDENTIAL_SCOPE: `${configuration} ${bucket} ${endpoint} auto`,
      [`KOFRA_S3_${role}_ACCESS_KEY_ID`]: id,
      [`KOFRA_S3_${role}_SECRET_ACCESS_KEY`]: key,
    },
  });
  const path = join(root, 'private-staging-s3.json');
  assert.equal(statSync(path).mode & 0o777, 0o600);
  const keys = JSON.parse(readFileSync(path));
  assert.deepEqual(keys, {
    [`${prefix}_S3_ENV_ACCESS_KEY_ID`]: id,
    [`${prefix}_S3_ENV_SECRET_ACCESS_KEY`]: key,
  });
  return keys;
};
