import type { Page } from '@playwright/test';
import { audio, expect, liveSuite, playLover, test } from './fixtures.js';

const position = (page: Page) => audio(page).evaluate((a: HTMLAudioElement) => a.currentTime);
// The queue as its panel lists it, one "Move … up" button per entry, in order.
const queueOrder = async (page: Page) => {
  const toggle = page.locator('#nt-player-queue');
  if (await toggle.getAttribute('aria-pressed') !== 'true') await toggle.click();
  return page.getByRole('button', { name: /^Move .+ up$/ }).evaluateAll((buttons) => buttons.map((b) => b.getAttribute('aria-label')));
};
const paused = async (page: Page) => (await audio(page).count()) === 0 || audio(page).evaluate((a: HTMLAudioElement) => a.paused).catch(() => true);

liveSuite('live connect', () => {
  test('a second tab takes over the track, then is paused and turned down from the first', async ({ browser, page, journey }) => {
    const other = await browser.newContext({
      storageState: process.env.NNTUNE_LIVE_STATE,
      baseURL: process.env.NNTUNE_LIVE_BASE ?? 'https://nntune.com'
    });
    const second = await other.newPage();
    try {
      await journey.step('play on the first tab', () => playLover(page));
      await journey.step('open the second tab', async () => {
        await second.goto('/library');
      });

      let startedAt = 0;
      await journey.step('the first tab lists the second', async () => {
        await page.getByTestId('connect-trigger').click();
        await expect(page.getByTestId('connect-current')).toContainText('Current device');
        await expect(page.getByTestId('connect-device')).toHaveCount(1, { timeout: 20_000 });
      });
      await journey.step('transfer to the second tab', async () => {
        startedAt = await position(page);
        await page.getByTestId('connect-device').click();
        await expect.poll(() => paused(second).then((value) => !value), { timeout: 30_000 }).toBe(true);
      });
      await journey.step('the position is kept', async () => {
        const at = await position(second);
        expect(at).toBeGreaterThanOrEqual(startedAt - 1);
        expect(at).toBeLessThanOrEqual(startedAt + 15);
        await expect.poll(() => position(second)).toBeGreaterThan(at);
      });
      await journey.step('the first tab stopped and says where it is listening', async () => {
        expect(await paused(page)).toBe(true);
        await expect(page.getByTestId('listening-bar')).toContainText('Listening on', { timeout: 20_000 });
      });

      await journey.step('pause from the first tab', async () => {
        await page.getByTestId('remote-play-pause').click();
        await expect.poll(() => paused(second), { timeout: 20_000 }).toBe(true);
        await expect(page.getByTestId('remote-play-pause')).toHaveAccessibleName('Play');
      });
      await journey.step('turn it down from the first tab', async () => {
        await page.getByTestId('remote-volume').fill('30');
        await expect.poll(() => audio(second).evaluate((a: HTMLAudioElement) => a.volume), { timeout: 20_000 }).toBeCloseTo(0.3, 1);
      });
      await journey.step('play from the first tab', async () => {
        await page.getByTestId('remote-play-pause').click();
        await expect.poll(() => paused(second).then((value) => !value), { timeout: 20_000 }).toBe(true);
      });
      let reordered: (string | null)[] = [];
      await journey.step('reorder the queue on the second tab', async () => {
        const before = await queueOrder(second);
        const third = second.getByRole('button', { name: /^Move .+ up$/ }).nth(2);
        await third.focus();
        await second.keyboard.press('Enter');
        await expect.poll(() => queueOrder(second)).not.toEqual(before);
        reordered = await queueOrder(second);
      });
      await journey.step('play here brings it back in the second tab\'s order', async () => {
        const left = await position(second);
        await page.getByTestId('play-here').click();
        await expect.poll(() => paused(page).then((value) => !value), { timeout: 30_000 }).toBe(true);
        expect(await position(page)).toBeGreaterThanOrEqual(left - 1);
        await expect.poll(() => paused(second), { timeout: 20_000 }).toBe(true);
        await expect.poll(() => queueOrder(page), { timeout: 20_000 }).toEqual(reordered);
      });
    } finally {
      await audio(page).evaluate((a: HTMLAudioElement) => a.pause()).catch(() => undefined);
      await other.close();
    }
  });
});
