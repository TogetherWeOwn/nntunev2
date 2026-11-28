'use strict';

const { registerHooks } = require('node:module');
const { readFileSync } = require('node:fs');
const { pathToFileURL } = require('node:url');

module.exports = function loadWorker(path, postgres = false, { workerTimers = false } = {}) {
  // Load the Worker with runtime modules that refuse calls outside the fixture.
  const workerUrl = workerTimers ? pathToFileURL(path).href : null;
  const workerStubs = new Map([
    ['cloudflare:workers', 'export const tracing = new Proxy({}, { get: refuse });'],
  ]);
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier === 'cloudflare:sockets') {
        const socketFixture = postgres
          ? './catalogue_postgres_socket.cjs'
          : '../../../stream/tests/fixtures/s3_fixture_sockets.cjs';
        return { url: pathToFileURL(require.resolve(socketFixture)).href, shortCircuit: true };
      }
      if (workerStubs.has(specifier)) {
        return { url: specifier, format: 'module', shortCircuit: true };
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (url === workerUrl) {
        // worker::Delay imports free timer functions. Bind those imports
        // locally and leave the Node global available to WebCrypto and fetch.
        const scope = JSON.stringify(require.resolve('./worker_timer_scope.cjs'));
        return {
          format: 'commonjs',
          source: `'use strict';\nconst { setTimeout, clearTimeout } = require(${scope})();\n${readFileSync(new URL(url), 'utf8')}`,
          shortCircuit: true,
        };
      }
      const stub = workerStubs.get(url);
      if (stub !== undefined) {
        return {
          format: 'module',
          source: `const refuse = () => { throw new Error('unexpected ${url} access'); };\n${stub}`,
          shortCircuit: true,
        };
      }
      return nextLoad(url, context);
    },
  });
  try {
    return require(path);
  } finally {
    hooks.deregister();
  }
};
