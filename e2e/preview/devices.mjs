import { expect } from '@playwright/test';
import { signIn, TEST_TONES_PATH } from '../scripts/preview-accounts.mjs';

// The songs are 14-second tones, so what must overlap has that long.
const song = (page, name) => page.getByRole('main').getByRole('button', { name: `Play ${name}` });
const player = (page, title) => page.locator(`[data-testid="player-play-pause"][title="${title}"]`).filter({ visible: true }).first();

/** The songs that this page sounds now: it counts only audio whose clock moves. */
const sounds = (page) => page.evaluate(async () => {
  const read = () => [...(window.previewAudio ?? [])].map((audio) => audio.paused || audio.ended ? NaN : audio.currentTime);
  const before = read();
  await new Promise((resolve) => setTimeout(resolve, 300));
  return read().filter((time, index) => time > before[index]).length;
});
const sounding = (page) => expect.poll(() => sounds(page), { timeout: 20_000 }).toBe(1);
// Only the first of the two sounds, in one and the same moment.
const moved = (to, from) => expect.poll(() => Promise.all([sounds(to), sounds(from)]), { timeout: 20_000 }).toEqual([1, 0]);
const revokeAll = (page) => page.evaluate(() => fetch('/v1/session/revoke-all', {
  method: 'POST', credentials: 'include', headers: { 'content-type': 'application/json' }, body: '{}'
}).then((r) => r.status));
const isCleanSync = async (response) => {
  if (!response.url().endsWith('/v1/me/devices/sync') || !response.ok()) return false;
  const body = await response.json().catch(() => null);
  return !body?.solo && Array.isArray(body?.devices) && body.devices.filter((d) => !d.is_self).length === 0;
};

/** Sets the devices of the Plus plan, and returns what they were. */
async function limit(owner, devices) {
  const form = owner.getByRole('form', { name: 'plus (devices)', exact: true });
  const field = form.getByRole('textbox');
  await expect(field).toBeVisible();
  const before = await field.inputValue();
  if (before === String(devices)) return before;
  await field.fill(String(devices));
  await form.getByRole('button').click();
  await expect(form.getByRole('status')).toHaveText(`Saved ${devices} ${devices === 1 ? 'device' : 'devices'}.`);
  return before;
}

/** The owner changes a plan on the admin page, and two browsers of one listener follow it without a new deploy. */
export default async function devices({ origin, check, device }) {
  const [owner, first, second] = await Promise.all([device(), device(), device()]);
  let solo, before;
  try {
    await signIn(owner, origin, 'owner');
    await owner.goto(`${origin}/admin/invite-policy`);
    before = await limit(owner, 2);
    check('owner-allows-two-devices', true);

    for (const page of [first, second]) {
      await page.addInitScript(() => {
        window.previewAudio = new Set();
        const { play } = HTMLMediaElement.prototype;
        HTMLMediaElement.prototype.play = function () { window.previewAudio.add(this); return play.call(this); };
      });
      await signIn(page, origin, 'walk');
      // A device that knows of no other asks the API for news only every 15 s, so wait until both have told it of themselves.
      const [synced] = await Promise.all([
        page.waitForResponse((response) => response.url().endsWith('/v1/me/devices/sync')),
        page.goto(origin + TEST_TONES_PATH),
      ]);
      if (page === first && !await isCleanSync(synced)) {
        // A reused preview DB can keep a solo row from an earlier run whose context closed without sign-off.
        await first.goto(`${origin}/pricing`);
        expect(await revokeAll(first)).toBe(200);
        await signIn(first, origin, 'walk');
        const cleaned = first.waitForResponse(isCleanSync, { timeout: 25_000 });
        await first.goto(origin + TEST_TONES_PATH);
        await cleaned;
      }
      await expect(song(page, 'Tone A')).toBeEnabled();
    }
    await song(first, 'Tone A').click();
    await sounding(first);
    await song(second, 'Tone B').click();
    await expect.poll(() => Promise.all([sounds(first), sounds(second)]), { timeout: 20_000 }).toEqual([1, 1]);
    check('two-devices-sound-at-once', true);

    // One device again. The next start on either one takes the place of the other. The second device makes the first of
    // them: it knew that the other one played before it started, and the first hears of that in its next sync.
    await limit(owner, 1);
    await song(second, 'Tone A').click();
    await moved(second, first);
    check('owner-allows-one-device', true);
    await first.getByTestId('play-here').click();
    await moved(first, second);
    check('play-here-moves-the-song', true);
    await player(first, 'Pause').click();
    await expect.poll(() => sounds(first), { timeout: 20_000 }).toBe(0);
    await player(first, 'Play').click();
    await moved(first, second);
    await player(second, 'Play').click();
    await moved(second, first);
    check('play-moves-it-back-after-a-pause', true);

    // Single-device checks: SPA navigation to /pricing, sign-out/sign-in, and offline resume of a loaded paused song.
    await second.context().close();
    await first.goto(`${origin}/pricing`);
    expect(await revokeAll(first)).toBe(200);
    await first.context().close();
    solo = await device();
    await solo.addInitScript(() => {
      window.previewAudio = new Set();
      const { play } = HTMLMediaElement.prototype;
      HTMLMediaElement.prototype.play = function () { window.previewAudio.add(this); return play.call(this); };
    });
    await signIn(solo, origin, 'walk');
    const aloneSync = solo.waitForResponse(isCleanSync, { timeout: 25_000 });
    await solo.goto(origin + TEST_TONES_PATH);
    await aloneSync;
    await expect(song(solo, 'Tone A')).toBeEnabled();

    await song(solo, 'Tone A').click();
    await sounding(solo);
    await solo.getByRole('button', { name: 'Account menu', exact: true }).click();
    await solo.getByRole('menuitem', { name: 'Account', exact: true }).click();
    const pricingLink = solo.getByRole('link', { name: 'Compare all plans', exact: true });
    await expect(pricingLink).toBeVisible();
    const removed = solo.waitForResponse((response) =>
      response.request().method() === 'DELETE' && /\/v1\/me\/devices\/[^/]+$/.test(new URL(response.url()).pathname));
    await pricingLink.click();
    expect((await removed).status()).toBe(204);
    await expect(solo).toHaveURL(`${origin}/pricing`);
    await solo.goBack();
    await expect(solo).toHaveURL(`${origin}/account/billing`);
    await solo.goBack();
    await expect(solo).toHaveURL(origin + TEST_TONES_PATH);
    await expect(song(solo, 'Tone B')).toBeEnabled();
    await song(solo, 'Tone B').click();
    await expect.poll(() => sounds(solo), { timeout: 12_000 }).toBe(1);
    await expect(solo.getByText(/Moving playback|Waiting for/)).toHaveCount(0);
    check('pricing-navigation-frees-device', true);

    await solo.getByRole('button', { name: 'Account menu', exact: true }).click();
    await solo.getByRole('menuitem', { name: 'Sign out', exact: true }).click();
    await expect(solo).toHaveURL(`${origin}/login`);
    await signIn(solo, origin, 'walk');
    await solo.goto(origin + TEST_TONES_PATH);
    await expect(song(solo, 'Tone A')).toBeEnabled();
    await song(solo, 'Tone A').click();
    await expect.poll(() => sounds(solo), { timeout: 12_000 }).toBe(1);
    await expect(solo.getByText(/Moving playback|Waiting for/)).toHaveCount(0);
    check('sign-out-frees-device', true);

    await player(solo, 'Pause').click();
    await expect.poll(() => sounds(solo), { timeout: 12_000 }).toBe(0);
    try {
      await solo.context().setOffline(true);
      await player(solo, 'Play').click();
      await expect.poll(() => sounds(solo), { timeout: 12_000 }).toBe(1);
      await expect(solo.getByText('Could not start playback.')).toHaveCount(0);
    } finally {
      await solo.context().setOffline(false).catch(() => {});
    }
    check('offline-resume-plays-loaded-song', true);

    await solo.goto(`${origin}/pricing`);
    expect(await revokeAll(solo)).toBe(200);
    await limit(owner, Number(before));
    before = undefined;
  } finally {
    if (before !== undefined) await limit(owner, Number(before)).catch(() => {});
    await Promise.all([owner, first, second, solo].filter(Boolean).map((page) =>
      page.context().isClosed() ? Promise.resolve() : page.context().close()));
  }
}
