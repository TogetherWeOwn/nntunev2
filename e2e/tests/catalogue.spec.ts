import { isDeepStrictEqual } from 'node:util';
import { test, expect, type APIResponse, type Page, type Response } from '@playwright/test';
import { accessHeaders, readApiBody, stagingBaseUrl } from '../helpers/access.js';
import { API, catalogueLibraryRows } from '../helpers/contract.js';
import albumVersions, { showUnavailable } from '../preview/album-versions.js';
import {
  apiGet,
  applyAccountToPage,
  requireApiAccount,
  tryMintTestAccount,
  waitForHydration,
} from '../helpers/accounts.js';

const sharedPublished = process.env.SHARED_CATALOGUE_PUBLISHED === 'true';
const bindingHeader = 'x-nntune-session-binding';
const optionalPreview = process.env.STAGING_BASE_URL?.trim() ? {} : {
  annotation: { type: 'skip', description: 'STAGING_BASE_URL not configured (pre-deploy) — see e2e/README.md.' },
};

async function mintFreshAccount(page: Page, baseURL: string): Promise<string> {
  const account = await tryMintTestAccount(page.request, baseURL);
  requireApiAccount(account, 'catalogue');
  await applyAccountToPage(page, account, baseURL);
  if (!account) throw new Error('Fresh catalogue account was not minted.');
  return account.email;
}

async function readCatalogueJson(response: APIResponse | Response): Promise<unknown> {
  const body = await readApiBody(response, response.url(), 'catalogue');
  expect(response.status(), `catalogue collection failed: HTTP ${response.status()}`).toBe(200);
  try {
    return JSON.parse(body) as unknown;
  } catch {
    throw new Error('Catalogue collection returned invalid JSON (body withheld).');
  }
}

async function readCollection(page: Page, baseURL: string, path: string): Promise<unknown> {
  const response = await apiGet(page.request, `${baseURL}${path}`, accessHeaders(), 'catalogue');
  return readCatalogueJson(response);
}

async function expectOwnBinding(page: Page, baseURL: string, response: APIResponse | Response): Promise<string> {
  const binding = response.headers()[bindingHeader] ?? '';
  expect(/^[A-Za-z0-9_-]{43}$/.test(binding), 'Library requires a browser session binding').toBe(true);
  const verifier = await readCollection(page, baseURL, '/v1/me/likes/session') as { session_binding?: unknown } | null;
  expect(verifier?.session_binding === binding, 'Library must be bound to the current cookie session').toBe(true);
  return binding;
}

test('catalogue aliases return the same library for each fresh account', optionalPreview, async ({ browser, request }) => {
  const baseURL = stagingBaseUrl('skip', 'catalogue');
  if (!baseURL) return;
  const emails: string[] = [];
  const bindings: string[] = [];
  for (let user = 0; user < 2; user += 1) {
    const context = await browser.newContext();
    try {
      const page = await context.newPage();
      emails.push(await mintFreshAccount(page, baseURL));
      const versioned = catalogueLibraryRows(await readCollection(page, baseURL, '/v1/library'), sharedPublished);
      const legacy = await apiGet(page.request, `${baseURL}${API.library}`, accessHeaders(), 'catalogue');
      const rows = catalogueLibraryRows(await readCatalogueJson(legacy), sharedPublished);
      expect(isDeepStrictEqual(rows, versioned), 'Library aliases must return identical rows').toBe(true);
      bindings.push(await expectOwnBinding(page, baseURL, legacy));
    } finally {
      await context.close();
    }
  }
  expect(emails[0] !== emails[1] && bindings[0] !== bindings[1],
    'each fresh account must have its own identity and Library binding').toBe(true);

  const anonymous = await apiGet(request, `${baseURL}${API.library}`, accessHeaders(), 'catalogue');
  await readApiBody(anonymous, anonymous.url(), 'catalogue');
  expect(anonymous.status(), 'Access alone must not authorize a Library read').toBe(401);
  expect(bindingHeader in anonymous.headers(), 'anonymous reads must not receive a binding').toBe(false);
});

test('catalogue collections expose member-scoped array contracts for a fresh account', optionalPreview, async ({ page }) => {
  const baseURL = stagingBaseUrl('skip', 'catalogue');
  if (!baseURL) return;
  await mintFreshAccount(page, baseURL);
  for (const path of ['/v1/tracks', '/v1/releases', '/v1/artists']) {
    const rows = await readCollection(page, baseURL, path);
    expect(Array.isArray(rows), 'catalogue collection must be an array').toBe(true);
    if (!sharedPublished) expect(Array.isArray(rows) && rows.length === 0, 'fresh catalogue must be empty').toBe(true);
  }
  const url = `${baseURL}/v1/releases/11111111-1111-4111-8111-111111111111`;
  const response = await apiGet(page.request, url, accessHeaders(), 'catalogue');
  await readApiBody(response, url, 'catalogue');
  expect(response.status(), 'release detail unknown to the mirror must be 404').toBe(404);
});

test('Library renders the real API state for a fresh account', optionalPreview, async ({ page }) => {
  const baseURL = stagingBaseUrl('skip', 'catalogue');
  if (!baseURL) return;
  await mintFreshAccount(page, baseURL);
  const expected = catalogueLibraryRows(await readCollection(page, baseURL, '/v1/library'), sharedPublished);
  const [response] = await Promise.all([
    page.waitForResponse(
      (response) =>
        response.url() === `${baseURL}${API.library}` && response.request().method() === 'GET',
      { timeout: 30_000 },
    ),
    page.goto(`${baseURL}/library/tracks`, { waitUntil: 'domcontentloaded', timeout: 30_000 }),
  ]);
  const rows = catalogueLibraryRows(await readCatalogueJson(response), sharedPublished);
  expect(isDeepStrictEqual(rows, expected), 'browser Library must receive the same account rows as the versioned API').toBe(true);
  await expectOwnBinding(page, baseURL, response);
  await waitForHydration(page, 'catalogue');
  const main = page.getByRole('main');
  await expect(main.getByRole('heading', { level: 1, name: 'New on NNTune', exact: true })).toBeVisible();
  if (sharedPublished) {
    const items = main.getByTestId('library-item');
    await expect(items.first()).toBeVisible();
    const ids = await items.evaluateAll((elements) => elements.map((item) => item.getAttribute('data-id')));
    expect(isDeepStrictEqual(ids, rows.map((row) => row.id)), 'rendered tracks must match the account Library').toBe(true);
  } else {
    await expect(main.getByRole('heading', { level: 2, name: 'Nothing new yet', exact: true })).toBeVisible();
    await expect(page.getByTestId('library-item')).toHaveCount(0);
  }
  await expect(page.getByTestId('library-stale-badge')).toHaveCount(0);
});

test('admin-published rich catalogue is shared by two fresh accounts', optionalPreview, async ({ browser }) => {
  test.fixme(!sharedPublished,
    'PARKED: un-park only after the admin consumer publishes a curated matched release to staging; set SHARED_CATALOGUE_PUBLISHED=true.');
  const baseURL = stagingBaseUrl('skip', 'catalogue');
  if (!baseURL) return;
  const identities: string[] = [];
  const libraries: unknown[] = [];
  for (let user = 0; user < 2; user += 1) {
    const context = await browser.newContext();
    try {
      const page = await context.newPage();
      identities.push(await mintFreshAccount(page, baseURL));
      libraries.push(catalogueLibraryRows(await readCollection(page, baseURL, '/v1/library'), sharedPublished));
    } finally {
      await context.close();
    }
  }
  expect(identities[0] !== identities[1], 'readers must be distinct fresh accounts').toBe(true);
  expect(isDeepStrictEqual(libraries[0], libraries[1]),
    'both fresh accounts must see the same shared rows').toBe(true);
});

test('the show-unavailable setting starts on and the member can turn it off', optionalPreview, async ({ page }) => {
  const baseURL = stagingBaseUrl('skip', 'catalogue');
  if (!baseURL) return;
  await mintFreshAccount(page, baseURL);
  expect(await readCollection(page, baseURL, '/v1/me/settings'), 'every member starts with songs we lack shown')
    .toMatchObject({ show_unavailable: true, autoplay: true });
  await showUnavailable(page, baseURL, false);
  expect(await readCollection(page, baseURL, '/v1/me/settings'), 'the choice is saved on the account')
    .toMatchObject({ show_unavailable: false, autoplay: true });
});

test('Other versions follows the missing music setting across reloads without losing the opened edition', async ({ page }) => {
  const origin = stagingBaseUrl('fail-closed', 'catalogue');
  if (!origin) throw new Error('The catalogue journey needs a preview origin.');
  await mintFreshAccount(page, origin);
  await albumVersions({ page, origin, check: (name, ok) => expect(ok, name).toBe(true) });
});
