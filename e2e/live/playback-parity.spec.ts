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

/**
 * Plays track 1 of Lover through to its end and judges the change to the next track from the real output.
 * The first part runs at 8x so the whole track is buffered from its start (a seek would split the buffer, and
 * a split buffer rightly keeps the player on the ordinary end-of-track advance); the last 90 s play at speed 1, so the hand-over
 * (which starts up to about 65 media seconds early at 8x) happens at normal speed.
 */
async function handover(page: Page) {
  await playLover(page);
  const outgoing = await audio(page).evaluate((a: HTMLAudioElement) => a.currentSrc);
  const marksBefore = await transitionMarks(page);
  await audio(page).evaluate((a: HTMLAudioElement) => { a.playbackRate = 8; });
  await expect.poll(() => audio(page).evaluate((a: HTMLAudioElement, src: string) => a.currentSrc !== src || a.duration - a.currentTime < 90, outgoing), { timeout: 90_000 }).toBe(true);
  await audio(page).evaluate((a: HTMLAudioElement) => { a.playbackRate = 1; });
  await expect.poll(() => audio(page).evaluate((a: HTMLAudioElement) => a.currentSrc), { timeout: 120_000 }).not.toBe(outgoing);
  const incoming = await audio(page).evaluate((a: HTMLAudioElement) => a.currentSrc);
  await audioEvent(page, 'ended', outgoing, 45_000);
  await page.waitForTimeout(3000);
  const early = (await transitionMarks(page)).filter((name) => name === 'committed').length - marksBefore.filter((name) => name === 'committed').length;
  const probe = await readAudioProbe(page);
  const at = (type: 'ended' | 'playing', src: string) => probe.events.find((event) => event.type === type && event.src === src)!.t;
  // Real tracks carry their own fade-outs and silences, so the hand-over is timed from the media events: how long after
  // the old track ended the new one started playing (0 when it was already playing).
  const lagMs = Math.max(0, at('playing', incoming) - at('ended', outgoing));
  return { ...analyseHandover(probe, outgoing, incoming), lagMs, early: early > 0 };
}
const transitionMarks = (page: Page) =>
  page.evaluate(() => performance.getEntriesByType('mark').filter((m) => m.name.startsWith('nntune:transition:')).map((m) => m.name.slice('nntune:transition:'.length)));

liveSuite('playback parity', () => {
  test('eight player features', async ({ page, journey }) => {
    test.setTimeout(600_000);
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
      record('3 gap_ms', true, String(Math.round(h.lagMs)));
      expect(h.early, JSON.stringify(h)).toBe(true);
      expect(h.lagMs, JSON.stringify(h)).toBeLessThan(150);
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
      expect(h.early, JSON.stringify(h)).toBe(true);
      expect(h.overlapMs, JSON.stringify(h)).toBeGreaterThan(3000);
      expect(h.lagMs, JSON.stringify(h)).toBe(0);
      // No dropout while blending; the exact dip and bump depend on how the real tracks end and begin.
      expect(h.steadyDb + h.minDb, JSON.stringify(h)).toBeGreaterThan(-40);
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
