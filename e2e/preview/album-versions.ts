import { expect, type Page } from '@playwright/test';

// The preview catalogue seeds two unplayable editions of Paper Boats.
const original = '460094ec-b903-5483-93cb-a427f2b07c8e';
const remaster = '2d9de022-7c56-5a1a-a3d6-ee8fd77f567f';
const title = 'Paper Boats (2023 Remaster)';

// Leaving a page that is still reading adds its database sessions to the next page's. Best effort.
export const quiet = (page: Page) => page.waitForLoadState('networkidle', { timeout: 10_000 }).catch(() => {});

export async function showUnavailable(page: Page, origin: string, show: boolean) {
  await quiet(page);
  await page.goto(`${origin}/settings`, { waitUntil: 'domcontentloaded', timeout: 30_000 });
  await expect(page.locator('html[data-hydrated]')).toBeAttached({ timeout: 30_000 });
  const toggle = page.getByRole('switch', { name: 'Show songs we don’t have yet' });
  await expect(toggle).toBeChecked({ checked: !show });
  const saved = page.waitForResponse((response) =>
    response.url() === `${origin}/v1/me/settings` && response.request().method() === 'PUT');
  await toggle.click();
  expect((await saved).ok()).toBe(true);
  await expect(toggle).toBeChecked({ checked: show });
}

type Walk = { page: Page; origin: string; check: (name: string, ok: boolean) => void };

export default async function albumVersions({ page, origin, check }: Walk) {
  const main = page.getByRole('main');
  const shelf = main.getByRole('region', { name: 'Other versions' });
  const url = `${origin}/album/${remaster}`;

  async function visit(show: boolean, reload = false) {
    const path = `${origin}/v1/release-groups/${remaster}${show ? '' : '?playable=1'}`;
    const read = page.waitForResponse(path);
    if (reload) await page.reload();
    else await page.goto(url);
    const response = await read;
    expect(response.status()).toBe(200);
    const detail = await response.json();
    expect(detail.album.release_mbid).toBe(remaster);
    // With browser playback off the API returns the full album, even for playable=1.
    const full = show || detail.tracks.length > 0;
    expect(detail.versions).toMatchObject((full ? [original, remaster] : [remaster])
      .map((release_mbid) => ({ release_mbid, track_count: 3, playable_count: 0 })));
    expect(detail.tracks).toMatchObject(full ? Array(3).fill({ available: false, release_mbid: remaster }) : []);
    await expect(page).toHaveURL(url);
    await expect(main.getByRole('heading', { level: 1, name: title, exact: true })).toBeVisible();
    if (show) {
      await expect(main.getByRole('list', { name: `${title} tracks` }).getByRole('listitem')).toHaveCount(3);
      await expect(shelf.getByRole('link')).toHaveCount(1);
      await expect(shelf.getByRole('link', { name: 'Paper Boats', exact: true })).toHaveAttribute('href', `/album/${original}`);
      await expect(shelf.getByRole('button', { name: 'Request Paper Boats', exact: true })).toBeAttached();
      await expect(main.getByRole('button', { name: `Request ${title}`, exact: true })).toBeVisible();
    } else {
      await expect(main.getByText('Nothing to play from this album yet.')).toBeVisible();
      await expect(main.getByRole('button', { name: 'Nothing to play yet' })).toBeDisabled();
      await expect(main.getByRole('button', { name: /^Request / })).toHaveCount(0);
      await expect(shelf).toHaveCount(0);
    }
  }

  await visit(true);
  await showUnavailable(page, origin, false);
  await visit(false);
  await visit(false, true);
  await showUnavailable(page, origin, true);
  await visit(true);
  await visit(true, true);
  await shelf.getByRole('link').click();
  await expect(page).toHaveURL(`${origin}/album/${original}`);
  await expect(main.getByRole('heading', { level: 1, name: 'Paper Boats', exact: true })).toBeVisible();
  const back = shelf.getByRole('link', { name: title, exact: true });
  check('other-versions-round-trip', await back.getAttribute('href') === `/album/${remaster}`);
}
