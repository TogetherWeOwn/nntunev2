'use strict';

const { createHash, randomBytes } = require('node:crypto');
const { createRequire } = require('node:module');
const { resolve } = require('node:path');
const { withStockTransport } = require('./staging_trial_cleanup_transport.cjs');
const stockHost = 'nntune-trial-db-op.nntune.com';
const sha256 = /^[a-f0-9]{64}$/;

async function invoke(bundlePath, env, outboundService, stock) {
  const fromWeb = createRequire(resolve(__dirname, '../../apps/web/package.json'));
  const fromWrangler = createRequire(fromWeb.resolve('wrangler/package.json'));
  const { Miniflare, Log, LogLevel, convertV4MiniflareOptions } = fromWrangler('miniflare');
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

function cleanupTarget(env) {
  const raw = env.CLEANUP_SCOPE ?? '';
  if (!raw || Buffer.byteLength(raw) > 8192
      || createHash('sha256').update(raw).digest('hex') !== env.CLEANUP_SCOPE_SHA256) return null;
  try {
    const host = JSON.parse(raw)?.database_host;
    if (typeof host !== 'string' || !host) return null;
    return host === stockHost ? 'stock' : 'direct';
  } catch {
    return null;
  }
}

function stockOrigin(env) {
  if (!env.CLEANUP_STOCK_PINS || env.CLEANUP_STOCK_PINS.length > 4096) return null;
  let pins;
  try {
    pins = JSON.parse(env.CLEANUP_STOCK_PINS, (key, value, context) => {
      if (key !== 'system_identifier') return value;
      return typeof value === 'number' ? context?.source : null;
    });
  } catch {
    return null;
  }
  const direct = pins?.routes?.direct;
  if (pins?.kind !== 'selfhost-pg18' || !Array.isArray(direct) || direct.length !== 2
      || direct[0] !== stockHost || direct[1] !== 5432
      || !Number.isInteger(pins.database_oid) || pins.database_oid < 1 || pins.database_oid > 0xffffffff
      || [16494, 16500].includes(pins.database_oid)
      || typeof pins.system_identifier !== 'string' || !/^[1-9][0-9]{0,19}$/.test(pins.system_identifier)
      || BigInt(pins.system_identifier) > 0xffffffffffffffffn || !env.CLEANUP_STOCK_CA
      || ![pins.ca_sha256, pins.server_sha256].every((pin) => typeof pin === 'string' && sha256.test(pin))) return null;
  return {
    transport: { hostname: direct[0], ca: env.CLEANUP_STOCK_CA,
      caSha256: pins.ca_sha256, leafSha256: pins.server_sha256 },
    route: { hostname: direct[0], origin_port: direct[1], database_oid: pins.database_oid,
      system_identifier: pins.system_identifier },
  };
}

async function run(bundlePath, env, outboundService) {
  const target = cleanupTarget(env);
  if (target === 'direct') return invoke(bundlePath, env, outboundService);
  if (target !== 'stock') return 'refused';
  const origin = stockOrigin(env);
  const port = Number(env.CLEANUP_ACCESS_PORT);
  if (!origin || !Number.isInteger(port) || port < 1 || port > 65535) return 'refused';
  return withStockTransport({ ...origin.transport, port }, (loopbackPort) => invoke(bundlePath, env, outboundService, {
    ...origin.route, loopback_port: loopbackPort,
  }));
}

module.exports = { invoke, cleanupTarget, stockOrigin, run };

if (require.main === module) {
  if (process.argv[2] === '--target') {
    const target = cleanupTarget(process.env);
    if (target === 'direct' || (target === 'stock' && stockOrigin(process.env))) console.log(target);
    else process.exitCode = 1;
  } else {
    run(process.argv[2], process.env).catch(() => 'unconfirmed').then((verdict) => {
      console.log(`Private staging fixture cleanup: ${verdict}`);
      if (verdict !== 'confirmed') process.exitCode = 1;
    });
  }
}
