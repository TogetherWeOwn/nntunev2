'use strict';

const { X509Certificate } = require('node:crypto');
const { once } = require('node:events');
const { createConnection, createServer } = require('node:net');
const { connect: tlsConnect } = require('node:tls');
const { setTimeout: delay } = require('node:timers/promises');

const sslRequest = Buffer.from('0000000804d2162f', 'hex');
const fingerprint = (certificate) => certificate.fingerprint256.replaceAll(':', '').toLowerCase();

async function connectOrigin({ port, hostname, ca, caSha256, leafSha256 }) {
  if (ca.length > 8192 || !/^-----BEGIN CERTIFICATE-----[\sA-Za-z0-9+/=]+-----END CERTIFICATE-----\s*$/.test(ca)
      || fingerprint(new X509Certificate(ca)) !== caSha256) {
    throw new Error('Invalid stock cleanup CA');
  }
  const socket = createConnection({ host: '127.0.0.1', port });
  let secure;
  try {
    const wait = { signal: AbortSignal.timeout(5000) };
    const answer = Promise.race([once(socket, 'data', wait), once(socket, 'end', wait)]);
    socket.write(sslRequest);
    const [data] = await answer;
    if (!data) throw Object.assign(new Error('Access listener closed before the SSL reply'), { code: 'ECONNRESET' });
    if (!data.equals(Buffer.from('S'))) throw new Error('Stock cleanup origin refused TLS');
    secure = tlsConnect({ socket, servername: hostname, ca, minVersion: 'TLSv1.3', rejectUnauthorized: true });
    await once(secure, 'secureConnect', { signal: AbortSignal.timeout(5000) });
    if (!secure.authorized || fingerprint(secure.getPeerX509Certificate()) !== leafSha256) {
      throw new Error('Stock cleanup origin leaf mismatch');
    }
    return secure;
  } catch (error) {
    secure?.destroy();
    socket.destroy();
    if (secure && ['ECONNREFUSED', 'ECONNRESET'].includes(error.code)) {
      throw new Error('Stock cleanup origin TLS failed', { cause: error });
    }
    throw error;
  }
}

async function withStockTransport(origin, invoke) {
  // Pin the origin before accepting the job-local PostgreSQL connection.
  let upstream;
  for (let attempt = 0; ; attempt += 1) {
    try {
      upstream = await connectOrigin(origin);
      break;
    } catch (error) {
      if (attempt === 10 || !['ECONNREFUSED', 'ECONNRESET'].includes(error.code)) throw error;
      await delay(250);
    }
  }
  let downstream;
  const server = createServer({ pauseOnConnect: true }, (client) => {
    if (downstream || upstream.destroyed) {
      client.destroy();
      return;
    }
    downstream = client;
    client.on('error', () => upstream.destroy());
    client.on('close', () => upstream.destroy());
    upstream.pipe(client).pipe(upstream);
  });
  upstream.on('error', () => downstream?.destroy());
  upstream.on('close', () => downstream?.destroy());
  try {
    server.listen(0, '127.0.0.1');
    await once(server, 'listening');
    return await invoke(server.address().port);
  } finally {
    downstream?.destroy();
    upstream.destroy();
    if (server.listening) {
      const closed = once(server, 'close');
      server.close();
      await closed;
    }
  }
}

module.exports = { withStockTransport };
