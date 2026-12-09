import { mkdirSync } from 'node:fs';
import type { Page } from '@playwright/test';
import { audio, expect, liveSuite, LOVER, navigate, playAlbum, test } from './fixtures.js';

const ARTIST = '/artist/20244d07-534f-4eff-b4d4-930878889970';
const screens = [['desktop', { width: 1440, height: 900 }], ['foldable', { width: 884, height: 1104 }], ['phone', { width: 390, height: 844 }]] as const;
// Set to a folder to keep a screenshot of each step; the live config never captures any on its own.
const SHOTS = process.env.NNTUNE_LIVE_SHOTS;
const shot = async (page: Page, name: string) => {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

const more = (page: Page) => page.getByRole('button', { name: 'More options', exact: true });
const queued = (page: Page) => page.locator('[data-testid="queue-item"]');
const playing = (page: Page) => expect.poll(() => audio(page).evaluate((a: HTMLAudioElement) => !a.paused && a.currentTime), { timeout: 45_000 }).toBeGreaterThanOrEqual(1);

liveSuite('live radio', () => {
  for (const [name, size] of screens) {
    test(`song radio from a row menu on ${name}`, async ({ page, journey }) => {
      await page.setViewportSize(size);
      await journey.step('open the album', async () => {
        await page.goto(LOVER);
        await expect(page.locator('main li button[aria-label^="More options for"]').first()).toBeVisible();
      });
      await journey.step('Go to song radio is in the row menu', async () => {
        await page.locator('main li button[aria-label^="More options for"]').first().click();
        await expect(page.getByRole('menuitem', { name: 'Go to song radio' })).toBeVisible();
        await shot(page, `song-radio-menu-${name}`);
      });
      await journey.step('it plays a radio of similar songs', async () => {
        await page.getByRole('menuitem', { name: 'Go to song radio' }).click();
        await playing(page);
        await navigate(page, '/queue');
        await expect.poll(() => queued(page).count(), { timeout: 30_000 }).toBeGreaterThan(20);
        await shot(page, `song-radio-queue-${name}`);
      });
    });
  }

  test('artist radio and album radio', async ({ page, journey }) => {
    await journey.step('artist radio', async () => {
      await page.goto(ARTIST);
      await more(page).click();
      await page.getByRole('menuitem', { name: 'Go to artist radio' }).click();
      await playing(page);
      await shot(page, 'artist-radio-desktop');
    });
    await journey.step('album radio', async () => {
      await page.goto(LOVER);
      await more(page).click();
      await page.getByRole('menuitem', { name: 'Go to album radio' }).click();
      await playing(page);
      await shot(page, 'album-radio-desktop');
    });
  });

  test('playlist: radio, Smart Shuffle and Enhance', async ({ page, journey }) => {
    test.setTimeout(240_000);
    const name = `e2e-live-radio-${Date.now()}`;
    const rows = () => page.getByRole('list', { name: `${name} tracks` }).getByRole('listitem');
    let id = '';
    const remove = async () => {
      await more(page).click();
      await page.getByRole('menuitem', { name: 'Delete' }).click();
      await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click();
      await expect(page).toHaveURL(/\/library$/);
    };
    try {
      await journey.step('make a playlist of four songs', async () => {
        await page.goto('/library');
        await page.getByRole('main').getByRole('button', { name: 'Create' }).click();
        await page.getByRole('menuitem', { name: 'Create a new playlist' }).click();
        await expect(page.getByRole('heading', { level: 1, name: /^My playlist #\d+$/ })).toBeVisible();
        id = /\/playlist\/([^/?#]+)/.exec(page.url())?.[1] ?? '';
        await page.getByRole('button', { name: 'Edit details' }).first().click();
        await page.getByRole('dialog').getByLabel('Name').fill(name);
        await page.getByRole('dialog').getByRole('button', { name: 'Save' }).click();
        await expect(page.getByRole('heading', { level: 1, name })).toBeVisible();
        await page.goto(LOVER);
        for (const index of [0, 1, 2, 3]) {
          await page.locator('main li button[aria-label^="More options for"]').nth(index).click();
          await page.getByRole('menuitem', { name: /^Add to playlist/ }).click();
          const saved = page.waitForResponse((r) => r.request().method() !== 'GET' && new URL(r.url()).pathname.startsWith('/v1/'));
          await page.getByRole('menuitem', { name }).click();
          await saved;
          await expect(page.getByText(`Added to ${name}`).first()).toBeVisible();
        }
        await page.goto(`/playlist/${id}`);
        await expect(rows()).toHaveCount(4);
      });
      await journey.step('the page offers Enhance, Smart Shuffle and playlist radio', async () => {
        await expect(page.getByRole('button', { name: 'Enhance' })).toBeVisible();
        for (const [size, dims] of screens) {
          await page.setViewportSize(dims);
          await shot(page, `playlist-before-${size}`);
        }
        await page.setViewportSize(screens[0][1]);
        await more(page).click();
        await expect(page.getByRole('menuitem', { name: 'Smart Shuffle' })).toBeVisible();
        await expect(page.getByRole('menuitem', { name: 'Start playlist radio' })).toBeVisible();
        await shot(page, 'playlist-menu-desktop');
        await page.keyboard.press('Escape');
      });
      await journey.step('Enhance adds songs that fit, between the existing ones', async () => {
        await page.getByRole('button', { name: 'Enhance' }).click();
        await expect(page.getByText(/^Enhanced with \d+ songs?\.$/)).toBeVisible({ timeout: 30_000 });
        await expect.poll(() => rows().count()).toBeGreaterThan(4);
        for (const [size, dims] of screens) {
          await page.setViewportSize(dims);
          await shot(page, `playlist-enhanced-${size}`);
        }
        await page.setViewportSize(screens[0][1]);
      });
      await journey.step('Smart Shuffle plays the playlist with marked suggestions', async () => {
        await more(page).click();
        await page.getByRole('menuitem', { name: 'Smart Shuffle' }).click();
        await playing(page);
        await navigate(page, '/queue');
        await expect(queued(page).first()).toBeVisible();
        await expect(page.getByText('Added by Smart Shuffle').first()).toBeVisible({ timeout: 30_000 });
        await shot(page, 'smart-shuffle-queue-desktop');
      });
      await journey.step('open the playlist again', async () => {
        await page.goto(`/playlist/${id}`);
        await expect(rows().first()).toBeVisible();
      });
      await journey.step('playlist radio plays', async () => {
        await more(page).click();
        await page.getByRole('menuitem', { name: 'Start playlist radio' }).click();
        await playing(page);
        await shot(page, 'playlist-radio-desktop');
      });
    } finally {
      if (id) {
        await page.goto(`/playlist/${id}`);
        if (await more(page).count()) await remove();
      }
    }
  });

  test('autoplay: the last song of the queue is followed by similar songs', async ({ page, journey }) => {
    await journey.step('Autoplay is on for the account', async () => {
      await page.goto('/home');
      const settings = await page.evaluate(() => fetch('/v1/me/settings', { cache: 'no-store' }).then((r) => r.json()));
      expect(settings.autoplay).toBe(true);
    });
    await journey.step('play the album and jump to its last song', async () => {
      await playAlbum(page, LOVER);
      await navigate(page, '/queue');
      await queued(page).last().getByRole('button', { name: /^Play / }).click();
      await playing(page);
    });
    await journey.step('similar songs are queued behind it, marked Autoplay', async () => {
      await expect(page.getByText('Autoplay', { exact: true }).first()).toBeVisible({ timeout: 30_000 });
      await shot(page, 'autoplay-queue-desktop');
    });
    await journey.step('the last song ends and the music carries on', async () => {
      const last = await audio(page).evaluate((a: HTMLAudioElement) => a.currentSrc);
      await expect.poll(() => audio(page).evaluate((a: HTMLAudioElement) => Number.isFinite(a.duration))).toBe(true);
      await audio(page).evaluate((a: HTMLAudioElement) => { a.currentTime = Math.max(0, a.duration - 3); });
      await expect.poll(() => audio(page).evaluate((a: HTMLAudioElement, from) => a.currentSrc !== from && !a.paused && a.currentTime, last), { timeout: 60_000 }).toBeGreaterThanOrEqual(1);
      await shot(page, 'autoplay-continued-desktop');
    });
  });
});
