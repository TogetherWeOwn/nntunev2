import assert from 'node:assert/strict';
import test from 'node:test';
import { fixture } from './fixtures/production-subsonic-provider.mjs';
import { run } from './production-subsonic.mjs';
test('default dry run makes no requests', () => run({}, {
  request: () => assert.fail('Unexpected I/O'), log: value => assert.equal(value.writes, 0),
}));
const rollbackFaults = ['remove', 'restore', 'scrub', 'access-close'];
for (const fault of ['none', 'clone', 'module', 'allocate', 'mint', 'publish', 'stream', 'revoke',
  'access-app', 'access-policy', 'policy-drift', 'neighbor-leak', ...rollbackFaults]) test('Subsonic recovery: ' + fault, async () => {
  const { phase, ordinaryApi, writes, evidence, isOff, isRedacted } = fixture(fault);
  if (fault === 'none' || rollbackFaults.includes(fault)) {
    await phase('activate');
    assert.equal(evidence.at(-1).phase, 'active');
    assert.equal((await ordinaryApi('prior')).version, evidence.at(-1).allocation.version);
    await assert.rejects(ordinaryApi('subsonic-off'), /Subsonic rollback/);
    if (rollbackFaults.includes(fault)) await assert.rejects(phase('rollback'));
    if (fault === 'restore') await assert.rejects(ordinaryApi('subsonic-off'), /Subsonic rollback/);
  } else await assert.rejects(phase('activate'), /rollback was verified/);
  await phase('rollback');
  await phase('rollback');
  await ordinaryApi('subsonic-off');
  assert.ok(isOff() && isRedacted());
  if (fault === 'none') {
    assert.ok(writes.indexOf('access-close') < writes.indexOf('remove'));
    await phase('activate');
    await phase('rollback');
  }
});
for (const [fault, mode, reason] of [['drift', 'activate', /build differs/], ['off-leak', 'activate', /off probe/],
  ['normalization-off', 'activate', /normalization is off/],
  ['foreign-upload', 'activate', /approved version/], ['foreign-scrub', 'rollback', /not owned/]]) {
  test('refuses writes on ' + fault, async () => {
    const { phase, writes } = fixture(fault);
    await assert.rejects(phase(mode), reason);
    assert.deepEqual(writes, []);
  });
}
test('rollback refuses a successful response that leaves the keys on the latest upload', async () => {
  const { phase, ordinaryApi } = fixture('scrub-no-effect');
  await phase('activate');
  await assert.rejects(phase('rollback'), /retained Subsonic secrets/);
  await assert.rejects(ordinaryApi('subsonic-off'), /Subsonic rollback/);
});
