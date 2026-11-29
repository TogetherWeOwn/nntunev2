'use strict';

const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { X509Certificate } = require('node:crypto');
const { once } = require('node:events');
const { mkdtempSync, readFileSync, rmSync } = require('node:fs');
const { createConnection, createServer } = require('node:net');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const { test } = require('node:test');
const { setTimeout: delay } = require('node:timers/promises');
const { createSecureContext, TLSSocket } = require('node:tls');
const { withStockTransport } = require('./staging_trial_cleanup_transport.cjs');

test('stock cleanup sends PostgreSQL startup only over the pinned origin', { timeout: 16_000 }, async () => {
  const dir = mkdtempSync(join(tmpdir(), 'trial-cleanup-transport-'));
  const certPath = join(dir, 'cert.pem');
  const keyPath = join(dir, 'key.pem');
  try {
    execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-noenc', '-days', '1',
      '-subj', '/CN=cleanup.test', '-addext', 'subjectAltName=DNS:cleanup.test',
      '-keyout', keyPath, '-out', certPath], { stdio: 'ignore', timeout: 5000 });
    const ca = readFileSync(certPath, 'ascii');
    const secureContext = createSecureContext({ cert: ca, key: readFileSync(keyPath), minVersion: 'TLSv1.3' });
    const sha = new X509Certificate(ca).fingerprint256.replaceAll(':', '').toLowerCase();
    let startup = 0;
    const availableAt = performance.now() + 3500;
    const server = createServer((socket) => {
      if (performance.now() < availableAt) {
        socket.once('data', () => socket.end());
        return;
      }
      socket.once('data', (message) => {
        if (message.toString('hex') !== '0000000804d2162f') return socket.destroy();
        socket.write('S');
        const secure = new TLSSocket(socket, { isServer: true, secureContext });
        secure.on('error', () => secure.destroy());
        secure.once('data', (payload) => {
          startup += 1;
          secure.end(payload);
        });
      });
    });
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    try {
      const origin = { hostname: 'cleanup.test', port: server.address().port, ca, caSha256: sha, leafSha256: sha };
      await withStockTransport(origin, async (port) => {
        // Leave the authenticated connection idle beyond the handshake timeout.
        await delay(5200);
        const client = createConnection({ host: '127.0.0.1', port });
        try {
          const reply = once(client, 'data', { signal: AbortSignal.timeout(3000) });
          client.write('synthetic startup');
          assert.equal((await reply)[0].toString(), 'synthetic startup');
        } finally {
          client.destroy();
        }
      });
      const unexpected = () => assert.fail('invalid stock target admitted');
      await assert.rejects(withStockTransport({ ...origin, hostname: 'wrong.test' }, unexpected),
        { code: 'ERR_TLS_CERT_ALTNAME_INVALID' });
      await assert.rejects(withStockTransport({ ...origin, caSha256: '0'.repeat(64) }, unexpected), /Invalid stock cleanup CA/);
      await assert.rejects(withStockTransport({ ...origin, leafSha256: '0'.repeat(64) }, unexpected), /origin leaf mismatch/);
      assert.equal(startup, 1);
    } finally {
      await new Promise((resolve) => server.close(resolve));
    }
  } finally {
    rmSync(dir, { recursive: true });
  }
});
