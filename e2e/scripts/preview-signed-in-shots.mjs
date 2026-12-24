#!/usr/bin/env node

// Browser proof of a PR preview as a signed-in member. CI runs `derive-key` then `prove`. Locally, with the seed in the
// environment, pass --pr --sha --subdomain, then --out [--path /p]... for screenshots, or `open` with --as listener|owner
// [--browser webkit] for a window to use by hand. The key reaches the preview origins by route, never extraHTTPHeaders.
// Output is redacted; `prove` creates --out only from verified files, so a refusal leaves nothing to upload.

import { createHmac, randomBytes } from 'node:crypto';
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const KEY_HEADER = 'x-nntune-test-site-key';
export const SESSION_COOKIE = '__Host-nntune-session';
export const WALK_PATH = fileURLToPath(new URL('../preview/walk.mjs', import.meta.url));
export const DEFAULT_PATHS = [
  '/artist/e0bd49e1-760f-58d3-920b-73e458d6fc58',
  '/artist/e565a316-6b55-5ae2-be3e-c92638159115',
];
// The one album that plays, for the preview's listener only.
export const TEST_TONES_PATH = '/album/0bbeff2d-9260-5630-a62f-a0621ca47991';
const PNG_MAGIC = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const NAME = /^[a-z0-9][a-z0-9-]{0,59}$/;

function checkedArgs(pr, subdomain) {
  if (!/^[0-9]{1,9}$/.test(pr) || !/^[a-z0-9][a-z0-9-]{0,62}$/.test(subdomain)) throw new Error('invalid --pr or --subdomain');
}

export function previewOrigin(pr, subdomain) {
  checkedArgs(pr, subdomain);
  return `https://ts-nntunev2-pr${pr}-web.${subdomain}.workers.dev`;
}

// The only origins that may carry the key: this PR's web and app Workers.
export function keyedOrigins(pr, subdomain) {
  checkedArgs(pr, subdomain);
  return ['web', 'app'].map((kind) => `https://ts-nntunev2-pr${pr}-${kind}.${subdomain}.workers.dev`);
}

// Mirrors deploy_test_site.py: HMAC-SHA256 of "<site>:<sha>" under the seed, first 43 hex characters.
export function deriveKey(seed, pr, sha) {
  if (!/^[A-Za-z0-9_-]{43}$/.test(seed) || !/^[0-9a-f]{40}$/.test(sha) || !/^[0-9]{1,9}$/.test(pr)) throw new Error('invalid seed, --pr or --sha');
  return createHmac('sha256', seed).update(`ts-nntunev2-pr${pr}:${sha}`).digest('hex').slice(0, 43);
}

export function redactor(...secrets) {
  const hidden = secrets.filter((value) => typeof value === 'string' && value.length > 0);
  return (text) => hidden.reduce((out, value) => out.split(value).join('[redacted]'), String(text));
}

export function isKeyedOrigin(url, origins) {
  try {
    return origins.includes(new URL(url).origin);
  } catch {
    return false;
  }
}

// A route, not extraHTTPHeaders: the key must never reach a third-party origin the page loads. Playwright applies
// these overrides to the routed request only, so a redirect to another origin does not carry the key.
export async function scopeKey(context, { key, origins }) {
  await context.route('**/*', (route) => {
    const request = route.request();
    return isKeyedOrigin(request.url(), origins)
      ? route.continue({ headers: { ...request.headers(), [KEY_HEADER]: key } })
      : route.continue();
  });
}

export async function mint(origin, key, fetchImpl = fetch) {
  const response = await fetchImpl(`${origin}/api/test-accounts`, {
    method: 'POST',
    headers: { [KEY_HEADER]: key, 'content-type': 'application/json', 'user-agent': 'NNTunePreviewShots/1.0' },
    body: JSON.stringify({ email: `shots-${randomBytes(6).toString('hex')}@example.test` }),
    redirect: 'manual',
  });
  if (response.status !== 201) throw new Error(`mint failed (HTTP ${response.status})`);
  const { session } = await response.json();
  if (typeof session !== 'string' || !session) throw new Error('mint returned no session');
  return session;
}

// The synthetic accounts of site_playback.py. The preview mails nothing: it hands out the code of an example.test address.
export async function signIn(page, origin, account) {
  await page.goto(`${origin}/login`);
  const status = await page.evaluate(async (email) => {
    const post = (path, body) => fetch(path, {
      method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body),
    });
    await post('/v1/auth/magic/start', { email });
    const { magic_token: token } = await (await post('/api/test-codes', { email })).json();
    return (await post('/v1/auth/magic/finish', { token })).status;
  }, `preview-${account}@example.test`);
  if (status !== 200) throw new Error(`sign-in as the preview ${account} failed (HTTP ${status})`);
}

// What may be uploaded: PNG screenshots and results.txt, nothing else, and no secret anywhere in them.
const MAX_FILE_BYTES = 20 * 1024 * 1024;

// Reads each file once, so the bytes checked are the bytes written. A throw here is a problem, never a pass.
export function readStaged(dir) {
  const files = [];
  const problems = [];
  try {
    for (const name of readdirSync(dir)) {
      const stat = lstatSync(path.join(dir, name));
      if (!stat.isFile()) problems.push(`${name}: not a plain file`);
      else if (stat.size > MAX_FILE_BYTES) problems.push(`${name}: too large`);
      else files.push({ name, data: readFileSync(path.join(dir, name)) });
    }
  } catch {
    problems.push('unreadable artifact directory');
  }
  return { files, problems };
}

export function verifyFiles(files, secrets) {
  const problems = [];
  const hidden = secrets.filter((value) => typeof value === 'string' && value.length > 0).map((value) => Buffer.from(value));
  for (const { name, data } of files) {
    if (name === 'results.txt') {
      const lines = data.toString('utf8').split('\n').filter(Boolean);
      if (!lines.every((line) => /^(PASS|FAIL) [a-z0-9][a-z0-9-]{0,59}$/.test(line))) problems.push('results.txt: not a pass/fail list');
    } else if (!(/^[a-z0-9][a-z0-9-]{0,59}\.png$/.test(name) && data.subarray(0, 8).equals(PNG_MAGIC))) {
      problems.push(`${name}: not a PNG screenshot`);
    }
    if (hidden.some((secret) => data.includes(secret))) problems.push(`${name}: contains a secret`);
  }
  return problems;
}

export function verifyArtifact(dir, secrets) {
  const { files, problems } = readStaged(dir);
  return [...problems, ...verifyFiles(files, secrets)];
}

// Run the PR's walk. Returns the number of failed checks. The walk writes into a private directory; `out` is
// created only after the walk and browser are gone, from bytes read once and verified, so nothing the walk
// leaves behind can reach the upload, and any failure leaves `out` absent.
export async function runProof({ origin, origins, key, session, specPath, out, say, contextOptions = {}, timeoutMs = 300_000 }) {
  const { chromium } = await import('@playwright/test');
  if (existsSync(out)) throw new Error('--out must not exist');
  const staging = mkdtempSync(path.join(tmpdir(), 'preview-shots-'));
  const results = [];
  const check = (name, ok) => {
    if (!NAME.test(name)) throw new Error('invalid check name');
    results.push(`${ok ? 'PASS' : 'FAIL'} ${name}`);
    say(results.at(-1));
  };
  try {
    const browser = await chromium.launch();
    try {
      const context = await browser.newContext({ viewport: { width: 1280, height: 900 }, ...contextOptions });
      await scopeKey(context, { key, origins });
      await context.addCookies([{ name: SESSION_COOKIE, value: session, url: origin, secure: true }]);
      const page = await context.newPage();
      page.setDefaultTimeout(30_000);
      // A browser of its own, signed out: a second device, or another account.
      const device = async () => {
        const own = await browser.newContext({ viewport: { width: 1280, height: 900 }, ...contextOptions });
        await scopeKey(own, { key, origins });
        const other = await own.newPage();
        other.setDefaultTimeout(30_000);
        return other;
      };
      const shot = async (name) => {
        if (!NAME.test(name)) throw new Error('invalid screenshot name');
        await page.screenshot({ path: path.join(staging, `${name}.png`), fullPage: true });
      };
      let timer;
      try {
        const { default: walk } = await import(pathToFileURL(specPath).href);
        await Promise.race([
          walk({ page, origin, shot, check, device }),
          new Promise((_, reject) => { timer = setTimeout(() => reject(new Error('walk timed out')), timeoutMs); }),
        ]);
      } catch (error) {
        say(`walk error: ${error instanceof Error ? error.message.split('\n')[0] : 'unknown'}`);
        check('walk-error', false);
      } finally {
        clearTimeout(timer);
      }
    } finally {
      await browser.close();
    }
    if (!results.length) check('empty-walk', false);
    writeFileSync(path.join(staging, 'results.txt'), results.join('\n') + '\n');
    const { files, problems } = readStaged(staging);
    problems.push(...verifyFiles(files, [key, session]));
    if (problems.length) throw new Error(`artifact refused: ${problems.length} problem(s)`);
    rmSync(out, { recursive: true, force: true });
    mkdirSync(out);
    try {
      for (const { name, data } of files) writeFileSync(path.join(out, name), data, { flag: 'wx' });
    } catch (error) {
      rmSync(out, { recursive: true, force: true });
      throw error;
    }
    return results.filter((line) => line.startsWith('FAIL')).length;
  } finally {
    rmSync(staging, { recursive: true, force: true });
  }
}

// Local mode: a window on the preview, signed in, until the person closes it. Run it twice for two devices.
export async function openWindow({ origin, origins, key, account, engine = 'chromium', say, headless = false, contextOptions = {} }) {
  if (!['owner', 'listener'].includes(account)) throw new Error('--as is owner or listener');
  if (!['chromium', 'webkit'].includes(engine)) throw new Error('--browser is chromium or webkit');
  const browser = await (await import('@playwright/test'))[engine].launch({ headless });
  try {
    const context = await browser.newContext({ viewport: null, ...contextOptions });
    await scopeKey(context, { key, origins });
    const page = await context.newPage();
    await signIn(page, origin, account);
    await page.goto(origin + (account === 'owner' ? '/admin/invite-policy' : TEST_TONES_PATH));
    say(`signed in as the preview ${account}; close the window to end`);
    if (!headless) await page.waitForEvent('close', { timeout: 0 });
  } finally {
    await browser.close();
  }
}

// Local mode: screenshots of fixed pages.
export async function capture({ origin, origins, key, session, paths, out, say, contextOptions = {} }) {
  const { chromium } = await import('@playwright/test');
  mkdirSync(out, { recursive: true });
  const browser = await chromium.launch();
  try {
    const context = await browser.newContext({ viewport: { width: 1280, height: 900 }, ...contextOptions });
    await scopeKey(context, { key, origins });
    await context.addCookies([{ name: SESSION_COOKIE, value: session, url: origin, secure: true }]);
    const page = await context.newPage();
    for (const [index, wanted] of paths.entries()) {
      if (!/^\/(?!\/)[^\s]*$/.test(wanted)) throw new Error('--path must be a path on the preview');
      const response = await page.goto(origin + wanted, { waitUntil: 'networkidle', timeout: 30_000 });
      const file = path.join(out, `${String(index + 1).padStart(2, '0')}${wanted.replace(/[^a-z0-9]+/gi, '-')}.png`);
      await page.screenshot({ path: file, fullPage: true });
      say(`HTTP ${response?.status() ?? 'none'} ${wanted} -> ${file}`);
    }
  } finally {
    await browser.close();
  }
}

function options(argv, names) {
  const values = { path: [] };
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i]?.replace(/^--/, '');
    if (!names.includes(name) || argv[i + 1] === undefined) throw new Error(`unknown or incomplete option ${name}`);
    if (name === 'path') values.path.push(argv[i + 1]);
    else values[name] = argv[i + 1];
  }
  for (const required of ['pr', 'subdomain', 'out']) if (names.includes(required) && !values[required]) throw new Error(`--${required} is required`);
  return values;
}

async function main() {
  const [mode, ...rest] = process.argv.slice(2);
  const seed = process.env.TEST_SITE_KEY_SEED ?? '';
  let envKey = process.env.PREVIEW_SITE_KEY ?? '';
  delete process.env.PREVIEW_SITE_KEY;
  let say = redactor(seed, envKey);
  try {
    if (mode === 'derive-key') {
      const [pr, sha] = rest;
      process.stdout.write(`${deriveKey(seed, pr, sha)}\n`);
      return;
    }
    const proving = mode === 'prove';
    const opening = mode === 'open';
    const args = options(proving || opening ? rest : process.argv.slice(2), proving ? ['pr', 'subdomain', 'out']
      : opening ? ['pr', 'sha', 'subdomain', 'as', 'browser'] : ['pr', 'sha', 'subdomain', 'out', 'path']);
    const origin = previewOrigin(args.pr, args.subdomain);
    const origins = keyedOrigins(args.pr, args.subdomain);
    if (!proving && !args.sha) throw new Error('--sha is required');
    const key = proving ? envKey : deriveKey(seed, args.pr, args.sha);
    if (!/^[0-9a-f]{43}$/.test(key)) throw new Error('PREVIEW_SITE_KEY is missing or malformed');
    envKey = '';
    say = redactor(seed, key);
    if (opening) return void await openWindow({ origin, origins, key, account: args.as, engine: args.browser, say: (line) => console.log(say(line)) });
    const session = await mint(origin, key);
    say = redactor(seed, key, session);
    if (proving) process.stdout.write(`::add-mask::${session}\n`);
    const log = (line) => console.log(say(line));
    // The walk is PR code: keep the key and session out of anything it prints.
    for (const stream of [process.stdout, process.stderr]) {
      const write = stream.write.bind(stream);
      stream.write = (chunk, ...more) => write(typeof chunk === 'string' ? say(chunk) : chunk, ...more);
    }
    if (proving) {
      const failed = await runProof({ origin, origins, key, session, specPath: WALK_PATH, out: path.resolve(args.out), say: log });
      if (failed) process.exitCode = 1;
    } else {
      await capture({ origin, origins, key, session, paths: args.path.length ? args.path : DEFAULT_PATHS, out: path.resolve(args.out), say: log });
    }
  } catch (error) {
    console.error(say(error instanceof Error ? error.message.split('\n')[0] : 'failed'));
    process.exitCode = process.exitCode || 3;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();
