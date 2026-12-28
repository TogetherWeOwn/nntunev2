import { expect } from '@playwright/test';
import albumVersions, { showUnavailable } from './album-versions.ts';
import devices from './devices.mjs';
import discography from './discography.mjs';

function submitsRequest(request) {
  if (['GET', 'HEAD', 'OPTIONS'].includes(request.method())) return false;
  const path = new URL(request.url()).pathname.replace(/\/+$/, '');
  return path === '/v1/track-requests' || path === '/v1/track-requests/retry' ||
    path === '/v1/live-requests' || path === '/v1/me/track-requests' || path.startsWith('/v1/me/track-requests/');
}

async function previewEditions({ page, origin, check }) {
  const original = '460094ec-b903-5483-93cb-a427f2b07c8e';
  const remaster = '2d9de022-7c56-5a1a-a3d6-ee8fd77f567f';
  const detail = `${origin}/v1/release-groups/`;
  // A minted member has playback off. Even playable=1 returns both empty editions.
  const hidden = [];
  const opened = [];
  const observe = response => {
    const url = response.url();
    if (url === detail + remaster + '?playable=1') hidden.push(response.json().catch(() => null));
    if (url === detail + original) opened.push(response.json().catch(() => null));
  };
  page.on('response', observe);
  await albumVersions({ page, origin, check });
  page.off('response', observe);
  expect(hidden.length).toBeGreaterThanOrEqual(2);
  for (const body of await Promise.all(hidden)) expect(body?.tracks).toHaveLength(3);
  expect(opened.length).toBeGreaterThanOrEqual(1);
  for (const body of await Promise.all(opened)) expect(body?.album.release_mbid).toBe(original);
  check('preview-empty-editions-hidden-after-reload', true);

  const main = page.getByRole('main');
  const title = 'Paper Boats (2023 Remaster)';
  const shelf = main.getByRole('region', { name: 'Other versions' });
  const back = shelf.getByRole('link', { name: title, exact: true });
  for (const reload of [false, true]) {
    const [read] = await Promise.all([page.waitForResponse(detail + remaster), reload ? page.reload() : back.click()]);
    expect(read.status()).toBe(200);
    expect((await read.json()).album.release_mbid).toBe(remaster);
    await expect(page).toHaveURL(`${origin}/album/${remaster}`);
    await expect(main.getByRole('heading', { level: 1, name: title, exact: true })).toBeVisible();
    await expect(main.getByRole('button', { name: `Request ${title}`, exact: true })).toBeVisible();
    await expect(shelf.getByRole('link')).toHaveAttribute('href', `/album/${original}`);
  }
  check('preview-selected-edition-return-and-reload', true);
}

// Client-only control. A minted member has no playable songs. Serve two separate fixture
// IDs unfiltered so hiding the entire shelf would fail even with playback off.
async function mixedFixture({ page, origin, check }) {
  const id = n => `bbbbbbbb-0000-4000-8000-${String(n).padStart(12, '0')}`;
  const empty = { release_mbid: id(1), title: 'Tides', track_count: 1, playable_count: 0 };
  const deluxe = { release_mbid: id(2), title: 'Tides (Deluxe)', track_count: 2, playable_count: 1 };
  const versions = [empty, deluxe];
  for (const edition of versions) {
    const { release_mbid, title } = edition;
    const tracks = [{ mbid: id(3), release_mbid, title: 'Low water', track_no: 1, available: false }];
    if (edition === deluxe) tracks.push({ mbid: id(4), release_mbid, title: 'Bonus', track_no: 2, available: true, track_id: id(5) });
    const json = { album: { mbid: id(6), release_mbid, title }, tracks, versions };
    await page.route(url => url.origin === origin && url.pathname === `/v1/release-groups/${release_mbid}`,
      route => route.request().method() === 'GET' ? route.fulfill({ json }) : route.fallback());
  }

  const main = page.getByRole('main');
  const shelf = main.getByRole('region', { name: 'Other versions' });
  const selected = edition => main.getByRole('heading', { level: 1, name: edition.title, exact: true });
  const link = edition => shelf.getByRole('link', { name: edition.title, exact: true });
  await showUnavailable(page, origin, false);
  await page.goto(`${origin}/album/${empty.release_mbid}`);
  await expect(page).toHaveURL(`${origin}/album/${empty.release_mbid}`);
  await expect(selected(empty)).toBeVisible();
  await expect(main.getByRole('button', { name: 'Nothing to play yet' })).toBeDisabled();
  await expect(shelf.getByRole('link')).toHaveCount(1);
  await expect(link(deluxe)).toHaveAttribute('href', `/album/${deluxe.release_mbid}`);
  await expect(main.getByRole('button', { name: /^Request / })).toHaveCount(0);
  await link(deluxe).click();
  await expect(page).toHaveURL(`${origin}/album/${deluxe.release_mbid}`);
  await expect(selected(deluxe)).toBeVisible();
  await expect(main.getByRole('button', { name: '2. Play Bonus', exact: true })).toBeEnabled();
  await expect(main.getByRole('button', { name: /^Request / })).toHaveCount(0);
  await expect(shelf).toHaveCount(0);
  check('fixture-playable-edition-retained', true);

  await showUnavailable(page, origin, true);
  await page.goto(`${origin}/album/${deluxe.release_mbid}`);
  await expect(selected(deluxe)).toBeVisible();
  await expect(shelf.getByRole('link')).toHaveCount(1);
  await expect(link(empty)).toHaveAttribute('href', `/album/${empty.release_mbid}`);
  await expect(shelf.getByRole('button', { name: 'Request Tides', exact: true })).toBeAttached();
  check('fixture-empty-edition-restored', true);
}

export default async function walk({ page, origin, shot, check, device }) {
  const context = page.context();
  let attempted = false;
  // A cancelled or rejected submission may never have a response.
  context.on('request', request => { if (submitsRequest(request)) attempted = true; });
  try {
    await context.route('**/*', route => {
      const request = route.request();
      if (submitsRequest(request) || new URL(request.url()).origin !== origin) return route.abort();
      return route.fallback();
    });
    page.on('response', response => {
      if (response.status() >= 500) console.log(`HTTP ${response.status()} ${new URL(response.url()).pathname}`);
    });
    const desktop = page.viewportSize();
    await discography({ page, origin, shot, check });
    await page.setViewportSize(desktop);
    expect(page.viewportSize()).toEqual(desktop);

    await previewEditions({ page, origin, check });
    await mixedFixture({ page, origin, check });
  } finally {
    await context.close();
    check('request-context-closed', context.isClosed());
    check('no-request-submitted', !attempted);
  }
  await devices({ origin, check, device });
}
