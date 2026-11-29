'use strict';

const { randomBytes } = require('node:crypto');
const { createRequire } = require('node:module');
const { resolve } = require('node:path');
const { withStockTransport } = require('./staging_trial_cleanup_transport.cjs');
const fromWeb = createRequire(resolve(__dirname, '../../apps/web/package.json'));
const fromWrangler = createRequire(fromWeb.resolve('wrangler/package.json'));
const { Miniflare, Log, LogLevel, convertV4MiniflareOptions } = fromWrangler('miniflare');

async function invoke(bundlePath, env, outboundService, stock) {
  const bundle = resolve(bundlePath);
  const bindings = Object.fromEntries([
    'CLEANUP_STAGE', 'CLEANUP_SCOPE', 'CLEANUP_SCOPE_SHA256', 'CLEANUP_APPROVAL',
    'CLEANUP_S3', 'CLEANUP_DATABASE_URL',
  ].map((name) => [name, env[name] ?? '']));
  const nonce = randomBytes(32).toString('hex');
  const options = convertV4MiniflareOptions({
    host: '127.0.0.1',
    cf: false,
    log: new Log(LogLevel.NONE),
    compatibilityDate: '2026-10-01',
    modulesRoot: bundle,
    modules: [
      { type: 'ESModule', path: resolve(bundle, 'worker/shim.mjs') },
      { type: 'ESModule', path: resolve(bundle, 'index.js') },
      { type: 'CompiledWasm', path: resolve(bundle, 'index_bg.wasm') },
    ],
    bindings: { ...bindings, CLEANUP_INVOCATION: nonce,
      CLEANUP_STOCK_ROUTE: stock ? JSON.stringify(stock) : '' },
    outboundService,
  });
  const runtime = new Miniflare({ ...options, telemetry: { enabled: false } });
  try {
    const response = await runtime.dispatchFetch('https://cleanup.invalid/', {
      method: 'POST',
      headers: { 'x-cleanup-invocation': nonce },
      signal: AbortSignal.timeout(30_000),
    });
    const verdict = { 200: 'confirmed', 403: 'refused', 409: 'withheld', 503: 'unconfirmed' }[response.status];
    return verdict === await response.text() ? verdict : 'unconfirmed';
  } finally {
    await runtime.dispose();
  }
}

module.exports = { invoke };

async function invokeStock(bundlePath, env) {
  if (!env.CLEANUP_STOCK_PINS || env.CLEANUP_STOCK_PINS.length > 4096) return 'refused';
  const pins = JSON.parse(env.CLEANUP_STOCK_PINS, (key, value, context) =>
    key === 'system_identifier' ? context?.source : value);
  const [hostname, originPort] = pins.routes.direct;
  const port = Number(env.CLEANUP_ACCESS_PORT);
  if (pins.kind !== 'selfhost-pg18' || hostname !== 'nntune-trial-db-op.nntune.com' || originPort !== 5432
      || !Number.isInteger(port) || port < 1 || port > 65535
      || !Number.isInteger(pins.database_oid) || pins.database_oid < 1 || pins.database_oid > 0xffffffff
      || pins.database_oid === 16500 || !/^[1-9][0-9]{0,19}$/.test(pins.system_identifier ?? '')
      || BigInt(pins.system_identifier) > 0xffffffffffffffffn || !env.CLEANUP_STOCK_CA) return 'refused';
  return withStockTransport({ port, hostname, ca: env.CLEANUP_STOCK_CA,
    caSha256: pins.ca_sha256, leafSha256: pins.server_sha256 }, (loopbackPort) => invoke(bundlePath, env, undefined, {
    hostname, origin_port: originPort, loopback_port: loopbackPort, database_oid: pins.database_oid,
    system_identifier: pins.system_identifier,
  }));
}

if (require.main === module) {
  const run = process.env.CLEANUP_ACCESS_PORT ? invokeStock : invoke;
  run(process.argv[2], process.env).catch(() => 'unconfirmed').then((verdict) => {
    console.log(`Private staging fixture cleanup: ${verdict}`);
    if (verdict !== 'confirmed') process.exitCode = 1;
  });
}
