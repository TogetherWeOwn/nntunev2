#!/usr/bin/env node
import { pathToFileURL } from 'node:url';

const APEX = 'https://nntune.com';

async function probe(url, request, init = {}) {
  try {
    return await request(url, {
      ...init, redirect: 'manual', cache: 'no-store', signal: AbortSignal.timeout(5_000),
    });
  } catch {
    throw new Error(`${url}: request failed`);
  }
}

export async function verifyPublicHomes(request = fetch) {
  const apex = await probe(APEX + '/', request, { method: 'HEAD' });
  if (apex.status !== 200) throw new Error(`${APEX}/: expected 200, got ${apex.status}`);
  const www = 'https://www.nntune.com/';
  const response = await probe(www + '?smoke=1', request, { method: 'HEAD' });
  if (response.status !== 301) throw new Error(`${www}: expected 301, got ${response.status}`);
  if (response.headers.get('location') !== APEX + '/?smoke=1') {
    throw new Error(`${www}: expected a redirect to the apex home, got a different location`);
  }
}

export async function verifyMemberBoundary({ request = fetch, headers = {} } = {}) {
  const checkLogin = async (path, extraHeaders) => {
    const response = await probe(APEX + path, request, { headers: { ...headers, ...extraHeaders } });
    await response.body?.cancel().catch(() => {});
    const location = response.headers.get('location');
    // A release from before the sign-in page knew where to return redirects to a bare `/login`.
    const signIn = ['/login', '/login?next=' + encodeURIComponent(path)];
    if (response.status !== 303 || !signIn.some((href) => [href, APEX + href].includes(location))) {
      throw new Error(`${path}: expected an app sign-in redirect, got ${response.status}`);
    }
  };
  for (const path of ['/library', '/now-playing', '/settings', '/admin', '/admin/invites', '/account/security', '/pricing', '/demo/player']) {
    await checkLogin(path);
  }
  await checkLogin('/library', { cookie: '__Host-nntune-session=access-off-invalid' });
  for (const path of ['/api/library', '/v1/library', '/v1/credentials', '/v1/me/likes/session']) {
    const response = await probe(APEX + path, request, { headers });
    await response.body?.cancel().catch(() => {});
    if (response.status !== 401 || !response.headers.get('content-type')?.startsWith('application/json')) {
      throw new Error(`${path}: expected app HTTP 401, got ${response.status}`);
    }
  }
}

export async function verifyInviteRequired({ request = fetch, headers = {} } = {}) {
  const response = await probe(APEX + '/v1/auth/passkey/register/start', request, {
    method: 'POST',
    headers: { ...headers, origin: APEX, 'content-type': 'application/json' },
    body: JSON.stringify({ email: 'nntune-access-off-smoke@example.invalid' }),
  });
  if (response.status !== 401) {
    await response.body?.cancel().catch(() => {});
    throw new Error('Production signup did not reject registration without an invite');
  }
  const denial = await response.json().catch(() => null);
  if (denial?.code !== 'invalid_invite') throw new Error('Production signup did not return invalid_invite');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  await verifyPublicHomes();
  await verifyMemberBoundary();
}
