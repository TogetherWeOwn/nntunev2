import { audio, expect, liveSuite, LOVER, navigate, playLover, test } from './fixtures.js';

const account = (page: import('@playwright/test').Page) => page.getByRole('button', { name: 'Account menu' });

liveSuite('live member', () => {
  test('login: the session is valid', async ({ page, journey }) => {
    await journey.step('open /library', () => page.goto('/library'));
    await journey.step('signed in', async () => {
      await expect(page).toHaveURL(/\/library/);
      await expect(page.getByRole('heading', { level: 1, name: 'Your Library' })).toBeVisible();
      await expect(account(page)).toBeVisible();
    });
  });

  test('home loads signed in', async ({ page, journey }) => {
    await journey.step('open /home', () => page.goto('/home'));
    await journey.step('greeting', async () => {
      await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
      await expect(account(page)).toBeVisible();
    });
  });

  test('queue lists the playing track', async ({ page, journey }) => {
    const title = await journey.step('play', () => playLover(page));
    await journey.step('open /queue', () => navigate(page, '/queue'));
    await journey.step('current entry', () =>
      expect(page.locator('[data-testid="queue-item"][aria-current="true"]')).toContainText(title));
  });

  test('now playing shows the playing track', async ({ page, journey }) => {
    const title = await journey.step('play', () => playLover(page));
    await journey.step('open /now-playing', () => navigate(page, '/now-playing'));
    await journey.step('current track', async () => {
      await expect(page.getByTestId('expanded-media')).toContainText(title);
      await expect(audio(page)).toHaveJSProperty('paused', false);
    });
  });

  test('library: save Lover, see it, unsave', async ({ page, journey }) => {
    const save = page.getByRole('button', { name: 'Save to Your Library' });
    await page.goto(LOVER);
    await expect(save).toBeEnabled();
    const wasSaved = (await save.getAttribute('aria-pressed')) === 'true';
    try {
      if (!wasSaved) await journey.step('save', async () => {
        await save.click();
        await expect(save).toHaveAttribute('aria-pressed', 'true');
      });
      const card = page.locator('main article a.title[href="/album/30e9785b-7b50-4d29-b3d1-96fb55e3397f"]');
      await journey.step('in /library (in-app navigation)', async () => {
        await navigate(page, '/library');
        await expect(card).toBeVisible();
      });
      await journey.step('in /library after a full reload', async () => {
        await page.reload();
        await expect(card).toBeVisible();
      });
      await journey.step('on the account, not only this browser', async () => {
        const response = await page.request.get('/v1/me/library');
        expect(response.ok()).toBe(true);
        const { items } = (await response.json()) as { items: { kind: string; id: string }[] };
        expect(items).toContainEqual(expect.objectContaining({ kind: 'album', id: LOVER.split('/').pop() }));
      });
    } finally {
      if (!wasSaved) {
        await page.goto(LOVER);
        if ((await save.getAttribute('aria-pressed')) === 'true') await save.click();
        await expect(save).toHaveAttribute('aria-pressed', 'false');
      }
    }
  });

  test('playlist: create and delete', async ({ page, journey }) => {
    const name = `e2e-live-${Date.now()}`;
    let id = '';
    const remove = async () => {
      await page.getByRole('button', { name: 'More options' }).click();
      await page.getByRole('menuitem', { name: 'Delete' }).click();
      await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click();
    };
    try {
      await journey.step('create', async () => {
        await page.goto('/library/tracks');
        await page.getByRole('button', { name: 'Create playlist' }).click();
        await page.getByRole('dialog').getByLabel('Name').fill(name);
        await page.getByRole('dialog').getByRole('button', { name: 'Create' }).click();
        await expect(page.getByRole('heading', { level: 1, name })).toBeVisible();
        id = page.url().split('/').pop() ?? '';
      });
      await journey.step('listed in /library (in-app navigation)', async () => {
        await navigate(page, '/library');
        await expect(page.locator(`main a[href="/playlist/${id}"]`).first()).toBeVisible();
        await navigate(page, `/playlist/${id}`);
        await expect(page.getByRole('heading', { level: 1, name })).toBeVisible();
      });
      await journey.step('still there after a full reload', async () => {
        await page.reload();
        await expect(page.getByRole('heading', { level: 1, name })).toBeVisible();
      });
      await journey.step('delete', async () => {
        await navigate(page, `/playlist/${id}`);
        await remove();
        await expect(page.getByRole('heading', { name: 'We couldn’t find that playlist' })).toBeVisible();
      });
    } finally {
      // Create navigates to the new playlist, so a failure after that still knows its id.
      id ||= /\/playlist\/([^/?#]+)/.exec(page.url())?.[1] ?? '';
      if (id) {
        await page.goto(`/playlist/${id}`);
        if (await page.getByRole('button', { name: 'More options' }).count()) await remove();
      }
    }
  });

  test('requests page loads', async ({ page, journey }) => {
    await journey.step('open /requests', () => page.goto('/requests'));
    await journey.step('heading and list', async () => {
      await expect(page.getByRole('heading', { level: 1, name: 'Requests' })).toBeVisible();
      await expect(page.getByRole('heading', { name: 'Your requests' })).toBeVisible();
    });
  });

  test('request a song: a missing track lands on /requests', async ({ page, journey }) => {
    // A request cannot be withdrawn and starts a real fetch, so it runs only when asked for.
    const query = process.env.NNTUNE_LIVE_REQUEST_QUERY;
    test.skip(!query, 'NNTUNE_LIVE_REQUEST_QUERY is not set');
    if (!query) return;
    await journey.step('search for songs', () => page.goto(`/search?${new URLSearchParams({ q: query, type: 'songs' })}`));
    const ask = page.getByRole('button', { name: /^Request / }).first();
    await journey.step('find an unavailable track', async () => {
      await expect(page.getByRole('list', { name: 'Songs' })).toBeVisible();
      test.skip((await ask.count()) === 0, `every "${query}" song is already fulfilled`);
    });
    const title = ((await ask.getAttribute('aria-label')) ?? '').replace(/^Request /, '');
    await journey.step('request it', async () => {
      await ask.click();
      await expect(page.getByRole('status').filter({ hasText: /^Requested/ }).first()).toBeVisible();
    });
    await journey.step('listed on /requests', async () => {
      await page.goto('/requests');
      await expect(page.getByRole('table', { name: 'Your track requests' })).toContainText(title);
    });
  });
});
