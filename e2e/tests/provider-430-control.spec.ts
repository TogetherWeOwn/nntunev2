import { test, expect } from '@playwright/test';
import { connect } from 'node:tls';
import { syntheticNntpEndpoint } from '../helpers/access.js';
import {
  PROVIDER_BUDGET_ENV,
  isNntpCode,
  mintProbeMessageId,
  readProviderBudget,
} from '../helpers/provider-budget.js';

test.skip(
  !process.env.STAGING_BASE_URL,
  'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.',
);

test.describe.configure({ retries: 0 });

const STEP_TIMEOUT_MS = 20_000;

function readReplyLine(
  socket: import('node:net').Socket,
  buffer: { text: string; bytes: number },
  context: string,
): Promise<string> {
  return new Promise((resolve, reject) => {
    const deadline = setTimeout(() => {
      cleanup();
      reject(new Error(`[${context}] timed out waiting for provider reply (names only).`));
    }, STEP_TIMEOUT_MS);
    const onData = (chunk: Buffer): void => {
      buffer.bytes += chunk.length;
      buffer.text += chunk.toString('utf8');
      const end = buffer.text.indexOf('\r\n');
      if (end !== -1) {
        const line = buffer.text.slice(0, end);
        buffer.text = buffer.text.slice(end + 2);
        cleanup();
        resolve(line);
      }
    };
    const onError = (error: Error): void => {
      cleanup();
      reject(new Error(`[${context}] provider socket error (names only): ${error.name}`));
    };
    const cleanup = (): void => {
      clearTimeout(deadline);
      socket.off('data', onData);
      socket.off('error', onError);
    };
    socket.on('data', onData);
    socket.on('error', onError);
  });
}

test('provider answers 430 for a never-posted article on one connection', async ({}, testInfo) => {
  const budget = readProviderBudget(process.env);
  expect(
    1 <= budget.maxConnections,
    `[provider-430] budget misconfigured (${PROVIDER_BUDGET_ENV} resolves below 1) — refusing to probe.`,
  ).toBe(true);

  const endpoint = syntheticNntpEndpoint();
  const password = process.env.SYNTHETIC_NNTP_PASS ?? '';
  if (!password) {
    throw new Error(
      '[provider-430] SYNTHETIC_NNTP_PASS is unset: the control needs the provider ' +
        'password from the environment (secret names only — never values).',
    );
  }
  const probeId = mintProbeMessageId();

  let peakConnections = 0;
  const buffer = { text: '', bytes: 0 };
  const socket = connect({
    host: endpoint.host,
    port: endpoint.port,
    servername: endpoint.host,
  });
  peakConnections = 1;
  const connected = new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => {
      socket.off('secureConnect', onSecureConnect);
      socket.off('error', onSocketError);
      socket.destroy();
      reject(new Error('[provider-430] provider connect timed out.'));
    }, STEP_TIMEOUT_MS);
    const onSecureConnect = (): void => {
      clearTimeout(timer);
      socket.off('error', onSocketError);
      resolve();
    };
    const onSocketError = (error: Error): void => {
      clearTimeout(timer);
      socket.off('secureConnect', onSecureConnect);
      reject(new Error(`[provider-430] provider connect failed (names only): ${error.name}`));
    };
    socket.once('secureConnect', onSecureConnect);
    socket.once('error', onSocketError);
  });

  let statVerdict = 'error';
  let failure: unknown = null;
  try {
    await connected;

    const failOn502 = (line: string, step: string): void => {
      if (isNntpCode(line, '502')) {
        throw new Error(
          `[provider-430] provider answered 502 at ${step} (too many connections): ` +
            'failing fast with no retry — the shared account keeps 8+ connections free ' +
            'for production. Close the socket and investigate concurrent provider use.',
        );
      }
    };

    const greeting = await readReplyLine(socket, buffer, 'provider-430-greeting');
    failOn502(greeting, 'greeting');
    if (!isNntpCode(greeting, '200') && !isNntpCode(greeting, '201')) {
      throw new Error('[provider-430] unexpected provider greeting (code only, no content).');
    }

    socket.write(`AUTHINFO USER ${endpoint.user}\r\n`);
    const userReply = await readReplyLine(socket, buffer, 'provider-430-auth-user');
    failOn502(userReply, 'AUTHINFO USER');
    if (!isNntpCode(userReply, '381') && !isNntpCode(userReply, '281')) {
      throw new Error('[provider-430] provider rejected AUTHINFO USER (code only, no content).');
    }
    if (isNntpCode(userReply, '381')) {
      socket.write(`AUTHINFO PASS ${password}\r\n`);
      const passReply = await readReplyLine(socket, buffer, 'provider-430-auth-pass');
      failOn502(passReply, 'AUTHINFO PASS');
      if (!isNntpCode(passReply, '281')) {
        throw new Error('[provider-430] provider authentication failed (code only, no content).');
      }
    }

    socket.write(`STAT ${probeId}\r\n`);
    const statReply = await readReplyLine(socket, buffer, 'provider-430-stat');
    failOn502(statReply, 'STAT');
    expect(
      isNntpCode(statReply, '430'),
      '[provider-430] expected 430 (no such article) for the never-posted probe ID.',
    ).toBe(true);

    socket.write('QUIT\r\n');
    await readReplyLine(socket, buffer, 'provider-430-quit').catch(() => 'quit-unconfirmed');
    statVerdict = '430';
  } catch (error) {
    failure = error;
  } finally {
    socket.destroy();
    peakConnections = Math.max(peakConnections, 1);
  }

  const evidence = {
    peakConnections,
    bytesFetched: buffer.bytes,
    statVerdict,
    budgetMaxConnections: budget.maxConnections,
  };
  let attachError: unknown = null;
  try {
    await testInfo.attach('provider-430-control-counts', {
      body: JSON.stringify(evidence, null, 2),
      contentType: 'application/json',
    });
  } catch (error) {
    attachError = error;
  }
  if (failure) throw failure;
  if (attachError) throw attachError;
  expect(
    peakConnections <= budget.maxConnections,
    `[provider-430] opened ${peakConnections} connections against a budget of ${budget.maxConnections}.`,
  ).toBe(true);
});
