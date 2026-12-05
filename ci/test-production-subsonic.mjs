import assert from 'node:assert/strict';
import test from 'node:test';
import { fixture } from './fixtures/production-subsonic-provider.mjs';
import { run } from './production-subsonic.mjs';

test('default dry run makes no requests', () => run({}, {
  request: () => assert.fail('Unexpected I/O'), log: value => assert.equal(value.writes, 0),
}));
for (const fault of ['early', 'drift', 'clone', 'module', 'allocate', 'mint', 'publish', 'stream', 'revoke',
  'remove', 'restore', 'scrub', 'none']) test('protected Subsonic phase and recovery: ' + fault, async () => {
  const { phase, ordinaryApi, writes, evidence, isOff, isRedacted } = fixture(fault);
  if (fault === 'early' || fault === 'drift') {
    await assert.rejects(phase('activate', fault === 'early' ? Date.parse('2026-12-05T17:00:00Z') : undefined));
    return assert.deepEqual(writes, []);
  }
  if (['remove', 'restore', 'scrub', 'none'].includes(fault)) {
    await phase('activate');
    assert.equal(evidence.at(-1).phase, 'active');
    assert.equal((await ordinaryApi('prior')).version, evidence.at(-1).allocation.version);
    await assert.rejects(ordinaryApi('subsonic-off'), /Subsonic rollback/);
    if (fault !== 'none') await assert.rejects(phase('rollback'));
  } else await assert.rejects(phase('activate'), /rollback was verified/);
  await phase('rollback');
  await phase('rollback');
  await ordinaryApi('subsonic-off');
  assert.ok(isOff() && isRedacted());
});
