import { test, expect } from '@playwright/test';
import { join } from 'node:path';
import { spawn } from 'node:child_process';
import {
  createServer,
  type IncomingMessage,
  type Server,
  type ServerResponse,
} from 'node:http';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('../..', import.meta.url));
const smokeCli = join(repoRoot, 'bin', 'smoke.mjs');

const VALID_SHA = 'a'.repeat(40);
const OTHER_SHA = 'b'.repeat(40);
const VERSION_UUID = '12345678-1234-1234-1234-123456789abc';

// Async child runner for cases where the child talks to an in-test HTTP
// stub: spawnSync would block the worker event loop, so the stub could never
// accept the child's connections. Async spawn keeps the loop (and the stub)
// alive while the child runs.
function runChild(
  cmd: string,
  args: string[],
  extraEnv: Record<string, string>,
  timeoutMs: number,
): Promise<{ status: number | null; output: string }> {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, {
      env: { ...process.env, ...extraEnv },
    });
    let output = '';
    child.stdout.on('data', (chunk) => {
      output += chunk;
    });
    child.stderr.on('data', (chunk) => {
      output += chunk;
    });
    const timer = setTimeout(() => {
      child.kill('SIGKILL');
      reject(new Error(`child timed out after ${timeoutMs}ms: ${output}`));
    }, timeoutMs);
    child.on('error', (err) => {
      clearTimeout(timer);
      reject(err);
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ status: code, output });
    });
  });
}

test.describe('smoke checker (fixture server, CLI contract)', () => {
  let server: Server;
  let base: string;
  let servedSha = VALID_SHA;
  let requireOverride = false;
  let overrideHits = 0;
  let totalHits = 0;

  const routes = (): Record<string, { json?: unknown; html?: string }> => ({
    '/api/health': { json: { ok: true, version: '9.9.9' } },
    '/api/ready': { json: { ok: true } },
    '/api/build': { json: { sha: servedSha } },
    '/': { html: '<html><body>NNTune home</body></html>' },
    '/signup': { html: '<html><body>Get started</body></html>' },
    '/pricing': { html: '<html><body>Plans and pricing</body></html>' },
    '/login': { html: '<html><body>Sign in</body></html>' },
  });

  test.beforeAll(async () => {
    server = createServer((req: IncomingMessage, res: ServerResponse) => {
      const url = new URL(req.url ?? '/', 'http://fixture');
      totalHits += 1;
      const override = req.headers['cloudflare-workers-version-overrides'];
      if (requireOverride && typeof override !== 'string') {
        res.writeHead(500, { 'content-type': 'text/plain' });
        res.end('override header required');
        return;
      }
      if (typeof override === 'string') overrideHits += 1;
      const route = routes()[url.pathname];
      if (!route) {
        res.writeHead(404, { 'content-type': 'text/plain' });
        res.end('not found');
        return;
      }
      if (route.json !== undefined) {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify(route.json));
      } else {
        res.writeHead(200, { 'content-type': 'text/html' });
        res.end(route.html);
      }
    });
    await new Promise<void>((resolve) => {
      server.listen(0, '127.0.0.1', () => resolve());
    });
    const address = server.address();
    const port = typeof address === 'object' && address ? address.port : 0;
    base = `http://127.0.0.1:${port}`;
  });

  test.afterAll(async () => {
    await new Promise<void>((resolve) => server.close(() => resolve()));
  });

  test.beforeEach(() => {
    servedSha = VALID_SHA;
    requireOverride = false;
    overrideHits = 0;
    totalHits = 0;
  });

  // Async spawn: the fixture server lives on this worker's event loop (see
  // runChild above).
  function runCli(...args: string[]) {
    return runChild(process.execPath, [smokeCli, ...args], {}, 60_000);
  }

  test('healthy fixture passes with the version-override header on every probe', async () => {
    // The fixture 500s any probe without the override header, so exit 0
    // proves the header rode on all 8 probes (3 JSON + 5 HTML).
    requireOverride = true;
    const result = await runCli(
      base,
      '--allow-indexable',
      '--version-override',
      `nntune-web="${VERSION_UUID}"`,
      '--expected-sha',
      VALID_SHA,
    );
    expect(result.status).toBe(0);
    expect(result.output).toContain('smoke ok');
    expect(totalHits).toBe(7);
    expect(overrideHits).toBe(7);
  });

  test('wrong expected SHA fails closed', async () => {
    const result = await runCli(
      base,
      '--allow-indexable',
      '--expected-sha',
      OTHER_SHA,
    );
    expect(result.status).toBe(1);
    expect(result.output).toContain('/api/build sha');
  });

  test('missing base URL is a usage error', async () => {
    expect((await runCli()).status).toBe(2);
  });

  test('malformed version-override is a usage error', async () => {
    const result = await runCli(base, '--version-override', 'bogus');
    expect(result.status).toBe(2);
    expect(result.output).toContain('version-override');
  });
});
