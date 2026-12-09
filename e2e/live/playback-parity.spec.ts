import { audio, expect, liveSuite, LOVER, playLover, test } from './fixtures.js';
import type { Page } from '@playwright/test';
import { mkdirSync, writeFileSync } from 'node:fs';
import { analyseHandover } from '../helpers/audio-probe.js';
import { audioEvent, installAudioProbe, readAudioProbe } from '../helpers/audio-probe-page.js';

// Proof for the eight player features on the real stream. Each check records
// pass/fail instead of throwing so one missing feature never hides the rest.
// Screenshots (the signed-in owner's own account) go only to NNTUNE_LIVE_SHOTS.
const shots = process.env.NNTUNE_LIVE_SHOTS;
const viewports = {
  desktop: { width: 1440, height: 900 },
  foldable: { width: 945, height: 980 },
  phone: { width: 390, height: 844 }
} as const;
const results: Record<string, { pass: boolean; note: string }> = {};
const record = (name: string, pass: boolean, note = '') => { results[name] = { pass, note }; };
const attempt = async (name: string, run: () => Promise<string | void>) => {
  try { record(name, true, (await run()) ?? ''); } catch (error) { record(name, false, String(error instanceof Error ? error.message : error).split('\n')[0]); }
};
const shoot = async (page: Page, name: string) => { if (shots) { mkdirSync(shots, { recursive: true }); await page.screenshot({ path: `${shots}/${name}.png` }); } };
const optionsButton = (page: Page) => page.getByRole('button', { name: 'Playback options' });

/** Plays track 1 of Lover from 14 s before its end and judges the change to the next track from the real output. */
async function handover(page: Page) {
  await playLover(page);
  const outgoing = await audio(page).evaluate((a: HTMLAudioElement) => a.currentSrc);
  await audio(page).evaluate((a: HTMLAudioElement) => { a.currentTime = Math.max(0, a.duration - 14); });
  await expect.poll(() => audio(page).evaluate((a: HTMLAudioElement) => a.currentSrc), { timeout: 60_000 }).not.toBe(outgoing);
  const incoming = await audio(page).evaluate((a: HTMLAudioElement) => a.currentSrc);
  await audioEvent(page, 'ended', outgoing, 45_000);
  await page.waitForTimeout(3000);
  return analyseHandover(await readAudioProbe(page), outgoing, incoming);
}

liveSuite('playback parity', () => {
  test('eight player features', async ({ page, journey }) => {
    test.setTimeout(240_000);
    await installAudioProbe(page);
    await page.setViewportSize(viewports.desktop);
    await journey.step('play', () => playLover(page));
    await shoot(page, 'player-desktop');

    let menuOpen = false;
    await attempt('1 equalizer', async () => {
      await optionsButton(page).click({ timeout: 4000 });
      menuOpen = true;
      await expect(page.getByText('Equalizer', { exact: false }).first()).toBeVisible({ timeout: 4000 });
      await shoot(page, 'options-desktop');
    });
    await attempt('2 playback speed in the player bar', async () => {
      expect(menuOpen, 'no Playback options menu').toBe(true);
      await expect(page.getByRole('combobox', { name: 'Playback speed' })).toBeVisible({ timeout: 4000 });
      await page.getByRole('combobox', { name: 'Playback speed' }).selectOption('1.5');
      expect(await audio(page).evaluate((a: HTMLAudioElement) => a.playbackRate)).toBe(1.5);
      await page.getByRole('combobox', { name: 'Playback speed' }).selectOption('1');
    });
    await attempt('5 sleep timer in the player bar', async () => {
      expect(menuOpen, 'no Playback options menu').toBe(true);
      await expect(page.getByText('Sleep timer', { exact: false }).first()).toBeVisible({ timeout: 4000 });
    });
    await page.keyboard.press('Escape');

    await attempt('7 keyboard shortcuts modal', async () => {
      await page.locator('main').click({ position: { x: 5, y: 5 } }).catch(() => {});
      await page.keyboard.press('?');
      await expect(page.getByRole('dialog', { name: /keyboard shortcuts/i })).toBeVisible({ timeout: 4000 });
      await shoot(page, 'shortcuts-desktop');
      await page.keyboard.press('Escape');
    });

    await attempt('6 picture-in-picture mini player', async () => {
      const mini = page.getByRole('button', { name: /mini player/i });
      await expect(mini).toBeVisible({ timeout: 4000 });
      const opened = page.context().waitForEvent('page', { timeout: 6000 }).catch(() => null);
      await mini.click();
      const popup = await opened;
      const inPage = await page.evaluate(() => Boolean((window as any).documentPictureInPicture?.window));
      expect(Boolean(popup) || inPage).toBe(true);
      if (popup) { await shoot(popup, 'mini-player'); await popup.close(); }
      return popup ? 'window' : 'document-pip';
    });

    await attempt('4 volume normalisation and 3a crossfade setting', async () => {
      await page.goto('/settings');
      await expect(page.getByRole('heading', { name: 'Playback' })).toBeVisible({ timeout: 6000 });
      await expect(page.getByRole('switch', { name: /normali[sz]e volume/i })).toBeVisible();
      await expect(page.getByRole('slider', { name: /crossfade/i })).toBeVisible();
      await expect(page.getByText('Equalizer').first()).toBeVisible();
      for (const [name, size] of Object.entries(viewports)) { await page.setViewportSize(size); await shoot(page, `settings-${name}`); }
      await page.setViewportSize(viewports.desktop);
    });

    await attempt('8 hide this song', async () => {
      await page.goto(LOVER);
      const row = page.getByRole('button', { name: /^\d+\. Play / }).first();
      await row.click({ button: 'right' });
      await expect(page.getByRole('menuitem', { name: /hide this song/i })).toBeVisible({ timeout: 4000 });
      await shoot(page, 'hide-menu-desktop');
      await page.keyboard.press('Escape');
    });

    // The change between two real tracks: gapless first, then a 6 s crossfade.
    await attempt('3 gapless: gap between tracks (ms)', async () => {
      const h = await handover(page);
      record('3 gap_ms', true, String(Math.round(h.gapMs)));
      expect(h.gapMs, JSON.stringify(h)).toBeLessThan(150);
      return JSON.stringify(h);
    });
    await attempt('3 crossfade: smooth blend', async () => {
      await page.evaluate(() => {
        const key = 'nntune:playback-prefs:v1';
        const prefs = JSON.parse(localStorage.getItem(key) ?? '{}');
        localStorage.setItem(key, JSON.stringify({ ...prefs, crossfadeSeconds: 6 }));
      });
      await page.reload();
      const h = await handover(page);
      record('3 crossfade_handover', true, JSON.stringify(h));
      expect(h.overlapMs, JSON.stringify(h)).toBeGreaterThan(3000);
      expect(h.gapMs, JSON.stringify(h)).toBeLessThan(100);
      expect(h.minDb, JSON.stringify(h)).toBeGreaterThan(-1.5);
      expect(h.maxDb, JSON.stringify(h)).toBeLessThan(3);
      expect(h.peak, JSON.stringify(h)).toBeLessThanOrEqual(1);
      return JSON.stringify(h);
    });

    for (const [name, size] of Object.entries(viewports)) {
      await page.setViewportSize(size);
      await shoot(page, `player-${name}`);
    }
    await journey.attach('playback-parity', results);
    if (shots) writeFileSync(`${shots}/results.json`, JSON.stringify(results, null, 2));
    const failed = Object.entries(results).filter(([, r]) => !r.pass).map(([name]) => name);
    expect(failed, JSON.stringify(results)).toEqual([]);
  });
});
