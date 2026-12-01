import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkHyperdrive } from './production-first-launch-provider.mjs';

test('production Hyperdrive requires a dedicated, cache-disabled launch database', async () => {
  const account = 'a'.repeat(32);
  const hyperdrive = 'b'.repeat(32);
  const host = 'nntune.postgres.psdb.cloud';
  const user = 'runtime.aaaaaaaaaa';
  const pins = { account, hyperdrive, host, user };
  const expected = {
    id: hyperdrive,
    origin: { database: 'nntunev2_production', scheme: 'postgres', host, port: 5432, user },
    caching: { disabled: true },
  };
  const read = result => async path => {
    assert.equal(path, `/accounts/${account}/hyperdrive/configs/${hyperdrive}`);
    return { result };
  };

  await checkHyperdrive(read(expected), pins, {});
  for (const result of [
    { ...expected, origin: { ...expected.origin, database: 'postgres' } },
    { ...expected, caching: { disabled: false } },
  ]) {
    await assert.rejects(checkHyperdrive(read(result), pins, {}), /Hyperdrive database/);
  }
  await assert.rejects(checkHyperdrive(read(expected), pins, { HYPERDRIVE_ID_STAGING: hyperdrive }),
    /Hyperdrive database/);
});
