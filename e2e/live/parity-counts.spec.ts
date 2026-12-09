import { expect, liveSuite, LOVER, test } from './fixtures.js';

const ARTIST = '/artist/20244d07-534f-4eff-b4d4-930878889970';
const MIN_MEMBERS_NOTE = 'counts appear only when at least 3 distinct members stand behind them';
const screens = [
  ['desktop', { width: 1440, height: 900 }],
  ['foldable', { width: 945, height: 900 }],
  ['phone', { width: 390, height: 844 }]
] as const;

type Row = { mbid: string; title: string; plays?: number };
type ArtistBody = { artist: { name: string; monthly_listeners?: number }; top_tracks: Row[] };
type AlbumBody = { album: { title: string }; tracks: Row[] };
type DaylistBody = { slot: string; part: string; title: string; subtitle: string; tracks: Row[]; reason: string | null };

const read = <T>(page: import('@playwright/test').Page, url: string) =>
  page.evaluate(async (target) => {
    const response = await fetch(target, { cache: 'no-store' });
    return { status: response.status, body: response.ok ? await response.json() : null };
  }, url) as Promise<{ status: number; body: T | null }>;

liveSuite('live parity: play counts, monthly listeners and the Daylist', () => {
  test('the artist and album APIs only ever send counts above the privacy floor', async ({ page, journey }, testInfo) => {
    await page.goto('/home');
    const artist = await journey.step('artist page', () => read<ArtistBody>(page, `/v1/artists${ARTIST.slice('/artist'.length)}`));
    const album = await journey.step('album page', () => read<AlbumBody>(page, `/v1/release-groups${LOVER.slice('/album'.length)}`));
    expect(artist.status).toBe(200);
    expect(album.status).toBe(200);
    const listeners = artist.body?.artist.monthly_listeners;
    const rows = [...(artist.body?.top_tracks ?? []), ...(album.body?.tracks ?? [])];
    for (const row of rows) if (row.plays !== undefined) expect(Number.isSafeInteger(row.plays) && row.plays >= 3).toBe(true);
    if (listeners !== undefined) expect(Number.isSafeInteger(listeners) && listeners >= 5).toBe(true);
    await journey.attach('counts-summary', {
      note: MIN_MEMBERS_NOTE,
      artist: { name: artist.body?.artist.name, monthly_listeners: listeners ?? null, top_tracks: (artist.body?.top_tracks ?? []).map((row) => ({ title: row.title, plays: row.plays ?? null })) },
      album: { title: album.body?.album.title, tracks: (album.body?.tracks ?? []).map((row) => ({ title: row.title, plays: row.plays ?? null })) }
    });
    const shown = rows.filter((row) => row.plays !== undefined).length + (listeners === undefined ? 0 : 1);
    testInfo.annotations.push({ type: 'counts-shown', description: `${shown} (${MIN_MEMBERS_NOTE})` });
  });

  test('the Daylist is a stable, playable mix and saves as a playlist', async ({ page, journey }) => {
    await page.goto('/home');
    // The page sends the browser's offset, so the API read must use it too; Node's zone can differ.
    const offset = await page.evaluate(() => -new Date().getTimezoneOffset());
    const url = `/v1/me/daylist?utc_offset=${offset}`;
    const first = await journey.step('first read', () => read<DaylistBody>(page, url));
    const second = await journey.step('second read', () => read<DaylistBody>(page, url));
    expect(first.status).toBe(200);
    // A slot boundary between the two reads is a different list, not a flaky one.
    if (second.body?.slot === first.body?.slot) expect(second.body).toEqual(first.body);
    const body = first.body!;
    expect(body.slot).toMatch(/^\d{4}-\d{2}-\d{2}-(morning|afternoon|evening|night)$/);
    expect(body.tracks.length).toBeLessThanOrEqual(30);
    await journey.attach('daylist-summary', { slot: body.slot, title: body.title, subtitle: body.subtitle, reason: body.reason, songs: body.tracks.length, titles: body.tracks.map((row) => row.title) });
    test.skip(!body.tracks.length, `this member's Daylist is empty (${body.reason})`);
    expect(body.tracks.length).toBeGreaterThanOrEqual(8);

    await page.goto('/daylist');
    await expect(page.getByRole('heading', { level: 1, name: body.title, exact: true })).toBeVisible();
    await expect(page.getByRole('list', { name: `${body.title} songs` }).getByRole('listitem')).toHaveCount(body.tracks.length);
    await page.getByRole('button', { name: 'Save as playlist' }).click();
    await expect(page.getByRole('link', { name: 'View playlist' })).toBeVisible();
    await page.goto((await page.getByRole('link', { name: 'View playlist' }).getAttribute('href'))!);
    await expect(page.getByRole('heading', { level: 1 })).toContainText(body.title);
    // The owner's real library: leave no saved Daylist behind.
    await page.getByRole('button', { name: 'More options', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Delete' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click();
    await expect(page).toHaveURL(/\/library$/);
  });

  for (const [name, viewport] of screens) {
    test(`screenshots at ${name}`, async ({ page }, testInfo) => {
      await page.setViewportSize(viewport);
      for (const [file, path] of [['artist', ARTIST], ['album', LOVER], ['daylist', '/daylist'], ['home', '/home']] as const) {
        await page.goto(path);
        await page.getByRole('main').waitFor();
        await page.waitForLoadState('networkidle');
        // decode() never settles for a lazy image that was not requested, so the wait is bounded.
        await page.evaluate(async () => {
          const settled = Promise.all([document.fonts.ready, ...[...document.images].filter((img) => img.getClientRects().length).map((img) => img.decode().catch(() => undefined))]);
          await Promise.race([settled, new Promise((done) => setTimeout(done, 5000))]);
        });
        await testInfo.attach(`${file}-${name}.png`, { body: await page.screenshot({ fullPage: true }), contentType: 'image/png' });
      }
    });
  }
});
