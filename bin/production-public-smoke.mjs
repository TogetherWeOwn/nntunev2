#!/usr/bin/env node
import { pathToFileURL } from 'node:url';

const APEX = 'https://nntune.com';
const WWW = 'https://www.nntune.com';

async function probe(url, request, init = {}) {
  let response;
  try {
    response = await request(url, {
      ...init, redirect: 'manual', cache: 'no-store', signal: AbortSignal.timeout(5_000),
    });
  } catch {
    throw new Error(`${url}: request failed`);
  }
  await response.body?.cancel().catch(() => {});
  return response;
}

function isAccessLocation(location, origin) {
  if (!location) return false;
  try {
    const host = new URL(location, origin).hostname.replace(/\.$/, '');
    return host === 'cloudflareaccess.com' || host.endsWith('.cloudflareaccess.com');
  } catch {
    return false;
  }
}

export async function verifyPublicHomes(request = fetch) {
  for (const origin of [APEX, WWW]) {
    const url = origin + '/';
    const response = await probe(url, request, { method: 'HEAD' });
    if (isAccessLocation(response.headers.get('location'), url)) {
      throw new Error(`${url}: Cloudflare Access redirect`);
    }
    if (!response.ok) throw new Error(`${url}: expected 2xx, got ${response.status}`);
  }
}

export async function verifyMemberBoundary({ request = fetch, headers = {} } = {}) {
  const checkLogin = async (path, expected, extraHeaders) => {
    const url = APEX + path;
    const response = await probe(url, request, { headers: { ...headers, ...extraHeaders } });
    const location = response.headers.get('location');
    if (response.status !== 303 || (location !== expected && location !== APEX + expected)) {
      throw new Error(`${path}: expected an app sign-in redirect, got ${response.status}`);
    }
  };
  for (const path of ['/library', '/now-playing', '/settings', '/admin', '/admin/invites', '/account/security']) {
    await checkLogin(path, '/login');
  }
  await checkLogin('/library', '/login', { cookie: '__Host-nntune-session=access-off-invalid' });
  for (const path of ['/api/library', '/v1/library', '/v1/credentials', '/v1/me/likes/session']) {
    const response = await probe(APEX + path, request, { headers });
    if (response.status !== 401) throw new Error(`${path}: expected app HTTP 401, got ${response.status}`);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    await verifyPublicHomes();
    await verifyMemberBoundary();
    console.log('Production public home and member session smoke passed.');
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
