import { audio, expect, expectCovers, fulfilledAlbums, liveSuite, LOVER, playLover, test } from './fixtures.js';

const ARTIST = '/artist/20244d07-534f-4eff-b4d4-930878889970';
const LOVER_RELEASE = '/album/1390df0b-e470-426d-bec6-8ba50190fdaa';
const results = (q: string, type: string) => `/search?${new URLSearchParams({ q, type })}`;
const cards = (page: import('@playwright/test').Page, kind: 'artist' | 'album') => page.locator(`main article a.title[href^="/${kind}/"]`);

liveSuite('live catalogue', () => {
  test('search: single word puts Taylor Swift first among artists', async ({ page, journey }) => {
    await journey.step('search "taylor"', () => page.goto(results('taylor', 'artists')));
    await journey.step('first artist', () => expect(cards(page, 'artist').first()).toHaveText('Taylor Swift'));
  });

  test('search: multi-word puts Lover first among albums', async ({ page, journey }) => {
    await journey.step('search "Lover Taylor Swift"', () => page.goto(results('Lover Taylor Swift', 'albums')));
    await journey.step('first album', async () => {
      await expect(cards(page, 'album').first()).toHaveText('Lover');
      await expect(page.locator('main article').first()).toContainText('Taylor Swift');
    });
  });

  test('search: nonsense shows an empty state', async ({ page, journey }) => {
    await journey.step('search "xqjvbkwpq"', () => page.goto(results('xqjvbkwpq', 'all')));
    await journey.step('empty state', () => expect(page.getByText('No results for “xqjvbkwpq”')).toBeVisible());
  });

  test('autocomplete: suggestions within 300 ms of the last keystroke', async ({ page, journey }) => {
    await page.goto('/home');
    await journey.step('type "tayl" in the top bar', async () => {
      const box = page.getByTestId('shell-topbar').getByRole('combobox', { name: 'Search', exact: true });
      await box.click();
      const controls = await box.getAttribute('aria-controls');
      const listbox = controls ? page.locator(`[id="${controls}"]`) : page.getByRole('listbox');
      const options = listbox.getByRole('option');
      await box.pressSequentially('tayl');
      const typed = Date.now();
      await expect(options.first()).toBeVisible({ timeout: 300 });
      await journey.attach('autocomplete-ms', { afterLastKeystroke: Date.now() - typed });
      await expect(options.first()).toContainText('Taylor Swift');
    });
  });

  test('album page: Lover has an enabled Play button', async ({ page, journey }) => {
    await journey.step('open Lover', () => page.goto(LOVER));
    await journey.step('play button', () => expect(page.getByRole('button', { name: 'Play Lover', exact: true })).toBeEnabled());
  });

  test('album page: a release id resolves to the album', async ({ page, journey }) => {
    await journey.step('open Lover by release id', () => page.goto(LOVER_RELEASE));
    await journey.step('resolves', async () => {
      await expect(page.getByRole('heading', { level: 1, name: 'Lover', exact: true })).toBeVisible();
      await expect(page.getByRole('heading', { name: 'We couldn’t find that album' })).toHaveCount(0);
    });
  });

  test('artist page: Taylor Swift', async ({ page, journey }) => {
    await journey.step('open artist', () => page.goto(ARTIST));
    await journey.step('heading and play', async () => {
      await expect(page.getByRole('heading', { level: 1, name: 'Taylor Swift', exact: true })).toBeVisible();
      await expect(page.getByRole('button', { name: 'Play Taylor Swift', exact: true })).toBeVisible();
    });
  });

  test('covers: album hero and search tiles load real images', async ({ page, journey }) => {
    await journey.step('album hero', async () => {
      await page.goto(LOVER);
      await expectCovers(journey, 'album-hero', page.locator('main img[alt="Lover cover"]'));
    });
    await journey.step('search tiles', async () => {
      await page.goto(results('taylor', 'albums'));
      await expectCovers(journey, 'search-tiles', page.locator('main article img[data-testid="track-artwork"]'));
    });
  });

  test('play: a fulfilled track starts and advances', async ({ page, journey }) => {
    await journey.step('play first fulfilled track', () => playLover(page));
    await journey.step('audio is playing', async () => {
      await expect(audio(page)).toHaveJSProperty('paused', false);
      expect(await audio(page).evaluate((a: HTMLAudioElement) => a.currentTime)).toBeGreaterThanOrEqual(2);
    });
  });

  test('every fulfilled album plays', async ({ page, journey }) => {
    const ids = fulfilledAlbums();
    test.skip(!ids.length, 'NNTUNE_LIVE_FULFILLED is not set');
    test.setTimeout(60_000 + ids.length * 30_000);
    const outcomes: { id: string; ok: boolean; reason?: string }[] = [];
    for (const id of ids) {
      await journey.step(`album ${id}`, async () => {
        await page.goto(`/album/${id}`);
        await page.locator('main[aria-busy="false"]').waitFor();
        const play = page.getByRole('button', { name: /^Play / }).first();
        const tracks = await page.getByRole('button', { name: /^\d+\. Play / }).count();
        const reason = (await play.count()) === 0 ? 'no Play button' : !(await play.isEnabled()) ? 'Play disabled' : tracks === 0 ? 'no available track' : undefined;
        outcomes.push({ id, ok: !reason, ...(reason && { reason }) });
      });
    }
    await journey.attach('fulfilled-albums', outcomes);
    expect(outcomes.filter((outcome) => !outcome.ok)).toEqual([]);
  });
});
