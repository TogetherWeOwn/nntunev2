#!/usr/bin/env node

// Screenshots of a PR preview site as a signed-in member, seed from the environment:
//   TEST_SITE_KEY_SEED=... node e2e/scripts/preview-signed-in-shots.mjs --pr N --sha <40-hex> --subdomain S --out DIR [--path /p]...
// The derived key goes only to the preview origin and is never printed: all output passes through the redactor.

import { createHmac, randomBytes } from 'node:crypto';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

export const KEY_HEADER = 'x-nntune-test-site-key';
export const SESSION_COOKIE = '__Host-nntune-session';
export const DEFAULT_PATHS = [
  '/artist/e0bd49e1-760f-58d3-920b-73e458d6fc58',
  '/artist/e565a316-6b55-5ae2-be3e-c92638159115',
];

export function previewOrigin(pr, subdomain) {
  if (!/^[0-9]{1,9}$/.test(pr) || !/^[a-z0-9][a-z0-9-]{0,62}$/.test(subdomain)) throw new Error('invalid --pr or --subdomain');
  return `https://ts-nntunev2-pr${pr}-web.${subdomain}.workers.dev`;
}

// Mirrors deploy_test_site.py: HMAC-SHA256 of "<site>:<sha>" under the seed, first 43 hex characters.
export function deriveKey(seed, pr, sha) {
  if (!/^[A-Za-z0-9_-]{43}$/.test(seed) || !/^[0-9a-f]{40}$/.test(sha)) throw new Error('invalid seed or --sha');
  return createHmac('sha256', seed).update(`ts-nntunev2-pr${pr}:${sha}`).digest('hex').slice(0, 43);
}

export function redactor(...secrets) {
  const hidden = secrets.filter((value) => typeof value === 'string' && value.length > 0);
  return (text) => hidden.reduce((out, value) => out.split(value).join('[redacted]'), String(text));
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

export async function capture({ origin, key, session, paths, out, say, contextOptions = {} }) {
  const { chromium } = await import('@playwright/test');
  mkdirSync(out, { recursive: true });
  const browser = await chromium.launch();
  try {
    const context = await browser.newContext({ viewport: { width: 1280, height: 900 }, ...contextOptions });
    // A route, not extraHTTPHeaders: the key must never reach a third-party origin the page loads.
    await context.route(`${origin}/**`, (route) =>
      route.continue({ headers: { ...route.request().headers(), [KEY_HEADER]: key } }));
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

function options(argv) {
  const values = { path: [] };
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i]?.replace(/^--/, '');
    if (!['pr', 'sha', 'subdomain', 'out', 'path'].includes(name) || argv[i + 1] === undefined) throw new Error(`unknown or incomplete option ${name}`);
    if (name === 'path') values.path.push(argv[i + 1]);
    else values[name] = argv[i + 1];
  }
  for (const required of ['pr', 'sha', 'subdomain', 'out']) if (!values[required]) throw new Error(`--${required} is required`);
  return values;
}

async function main() {
  const seed = process.env.TEST_SITE_KEY_SEED ?? '';
  let say = redactor(seed);
  try {
    const args = options(process.argv.slice(2));
    const origin = previewOrigin(args.pr, args.subdomain);
    const key = deriveKey(seed, args.pr, args.sha);
    say = redactor(seed, key);
    const session = await mint(origin, key);
    say = redactor(seed, key, session);
    const log = (line) => console.log(say(line));
    await capture({ origin, key, session, paths: args.path.length ? args.path : DEFAULT_PATHS, out: path.resolve(args.out), say: log });
  } catch (error) {
    console.error(say(error instanceof Error ? error.message.split('\n')[0] : 'failed'));
    process.exitCode = 1;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();
