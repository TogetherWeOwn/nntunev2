import { audio, expect, expectCovers, liveSuite, LOVER, playAlbum, playLover, test } from './fixtures.js';

const ARTIST = '/artist/20244d07-534f-4eff-b4d4-930878889970';
const LOVER_RELEASE = '/album/1390df0b-e470-426d-bec6-8ba50190fdaa';
const CLAYMAN = '/album/088345b2-2604-344d-bf53-0fc1628629b8';
const CLAYMAN_2020 = '/album/2db7d61a-b687-4956-b67c-105a56011bef';
const results = (q: string, type: string) => `/search?${new URLSearchParams({ q, type })}`;
const cards = (page: import('@playwright/test').Page, kind: 'artist' | 'album') => page.locator(`main article a.title[href^="/${kind}/"]`);
const REQUEST_LIST_MAX = 100;

type MemberRequest = { kind: 'release' | 'recording'; mbid: string; title: string; progress: string };
type Track = { mbid: string; title: string; available: boolean };
type Tracks = { tracks: Track[] };
const titleKey = (title: string) => title.trim().toLowerCase();

const read = <T>(page: import('@playwright/test').Page, url: string, headers: Record<string, string> = {}) =>
  page.evaluate(async ([target, sent]) => {
    const response = await fetch(target, { headers: sent, cache: 'no-store' });
    return { status: response.status, body: response.ok ? await response.json() : null };
  }, [url, headers] as const) as Promise<{ status: number; body: T | null }>;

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

  test('search: tags narrow the results', async ({ page, journey }) => {
    await journey.step('search artist:"taylor swift" album:lover', () => page.goto(results('artist:"taylor swift" album:lover', 'albums')));
    await journey.step('only Lover by Taylor Swift', async () => {
      await expect(cards(page, 'album').first()).toHaveText('Lover');
      await expect(page.locator('main article').first()).toContainText('Taylor Swift');
    });
  });

  test('search: the Lyrics chip takes three words and answers either way', async ({ page, journey }) => {
    await journey.step('two words', async () => {
      await page.goto(results('hello there', 'lyrics'));
      await expect(page.getByText('Lyrics search needs 3 or more words.')).toBeVisible();
    });
    await journey.step('three words', async () => {
      await page.goto(results('hello is it me', 'lyrics'));
      await expect(page.getByText('Search isn’t available right now.')).toHaveCount(0);
      await expect(page.getByRole('list', { name: 'Lyrics match' }).or(page.getByText('No lyrics for “hello is it me”'))).toBeVisible();
    });
  });

  test('live search: typing in the top bar updates the URL and the results page', async ({ page, journey }) => {
    await page.goto('/home');
    await journey.step('type "taylor" in the top bar', async () => {
      const box = page.getByTestId('shell-topbar').getByRole('searchbox', { name: 'Search', exact: true });
      await box.click();
      await box.pressSequentially('taylor', { delay: 120 });
      const typed = Date.now();
      await expect(page).toHaveURL(/\/search\?q=taylor$/);
      await expect(page.getByRole('main').getByRole('status')).toHaveText(/results? for “taylor”/, { timeout: 3000 });
      await journey.attach('live-results-ms', { afterLastKeystroke: Date.now() - typed });
      await expect(page.getByRole('listbox')).toHaveCount(0);
      await expect(page.getByRole('main').getByRole('link', { name: 'Taylor Swift' }).first()).toBeVisible();
    });
  });

  test('album page: Lover has an enabled Play button', async ({ page, journey }) => {
    await journey.step('open Lover', () => page.goto(LOVER));
    await journey.step('play button', () => expect(page.getByRole('button', { name: 'Play Lover', exact: true })).toBeEnabled());
  });

  test('album page: the footer names the release and a song opens its credits', async ({ page, journey }) => {
    await journey.step('open Lover', () => page.goto(LOVER));
    await journey.step('footer shows the label and a ℗ line', async () => {
      const footer = page.getByLabel('Release details');
      await expect(footer).toBeVisible();
      await expect(footer).toContainText('℗');
    });
    await journey.step('Show credits from the first row menu', async () => {
      await page.getByTestId('track-more').first().click();
      await page.getByRole('menuitem', { name: 'Show credits' }).click();
      const dialog = page.getByRole('dialog');
      await expect(dialog.getByRole('heading', { level: 3, name: 'Performed by' })).toBeVisible();
      await expect(dialog.getByRole('heading', { level: 3, name: 'Source' })).toBeVisible();
      await dialog.getByRole('button', { name: 'Close' }).click();
      await expect(dialog).toHaveCount(0);
    });
  });

  test('album page: a release id opens that version and keeps its address', async ({ page, journey }) => {
    await journey.step('open Lover by release id', () => page.goto(LOVER_RELEASE));
    await journey.step('resolves', async () => {
      await expect(page.getByRole('heading', { level: 1, name: 'Lover', exact: true })).toBeVisible();
      await expect(page.getByRole('heading', { name: 'We couldn’t find that album' })).toHaveCount(0);
      await expect(page).toHaveURL(LOVER_RELEASE);
    });
  });

  test('album page: each version of an album opens on its own', async ({ page, journey }) => {
    await journey.step('open Clayman', () => page.goto(CLAYMAN));
    const versions = page.getByRole('region', { name: 'Other versions' });
    await journey.step('the 2020 edition is another version', () => expect(versions.getByRole('link', { name: 'Clayman (20th Anniversary Edition)' })).toBeVisible());
    await journey.step('open it', () => versions.getByRole('link', { name: 'Clayman (20th Anniversary Edition)' }).click());
    await journey.step('it opens on its own address', async () => {
      await expect(page).toHaveURL(CLAYMAN_2020);
      await expect(page.getByRole('heading', { level: 1, name: 'Clayman (20th Anniversary Edition)' })).toBeVisible();
      await expect(page.getByRole('region', { name: 'Other versions' }).getByRole('link', { name: 'Clayman', exact: true }).first()).toBeVisible();
    });
  });

  test('share: an album link previews with its cover and its embed can be framed', async ({ page, journey }) => {
    const id = LOVER.split('/').pop();
    await journey.step('share page carries the preview card', async () => {
      const html = await (await page.request.get(`/s/album/${id}`)).text();
      expect(html).toContain('property="og:title" content="Lover"');
      expect(html).toMatch(/property="og:image" content="https:\/\/[^"]+\/v1\/art\/release-group\//);
    });
    await journey.step('embed drops frame protection, the app keeps it', async () => {
      const embed = await page.request.get(`/embed/album/${id}`);
      expect(embed.headers()['x-frame-options']).toBeUndefined();
      expect(embed.headers()['content-security-policy']).toContain('frame-ancestors *');
      expect((await page.request.get('/login')).headers()['x-frame-options']).toBe('DENY');
    });
  });

  test('share: a member can request an unavailable song without a login prompt', async ({ page, journey }) => {
    const id = '6624980c-4eff-444d-9e75-66f756a58ccd';
    await journey.step('open the shared recording', async () => {
      const [response] = await Promise.all([
        page.waitForResponse((res) => new URL(res.url()).pathname === `/v1/tracks/${id}`),
        page.goto(`/s/track/${id}`)
      ]);
      expect([200, 404]).toContain(response.status());
      test.skip(response.ok() && (await response.json()).available === true, 'this recording is now playable');
    });
    await journey.step('show the request action without asking the member to log in', async () => {
      const request = page.getByRole('button', { name: 'Request Cruel Summer' });
      await expect(request).toBeVisible();
      await expect(request.getByText('Request this')).toBeInViewport({ ratio: 0.9 });
      await expect(page.getByRole('banner').getByRole('link', { name: 'Log in' })).toBeHidden();
    });
  });

  test('artist page: Taylor Swift', async ({ page, journey }) => {
    await journey.step('open artist', () => page.goto(ARTIST));
    await journey.step('heading and play', async () => {
      await expect(page.getByRole('heading', { level: 1, name: 'Taylor Swift', exact: true })).toBeVisible();
      await expect(page.getByRole('button', { name: 'Play Taylor Swift', exact: true })).toBeVisible();
      await expect(page.getByRole('heading', { level: 2, name: 'About', exact: true })).toBeVisible();
    });
    await journey.step('discography switches from songs to a filtered album grid', async () => {
      await page.goto(`${ARTIST}/discography`);
      const sort = page.getByRole('button', { name: 'Sort and view' });
      await sort.click();
      await page.getByRole('menuitemcheckbox', { name: 'List' }).click();
      await expect(page.locator('main article ol').first()).toBeVisible();
      await page.getByRole('button', { name: /^Release type:/ }).click();
      await page.getByRole('menuitemcheckbox', { name: 'Albums', exact: true }).click();
      await sort.click();
      await page.getByRole('menuitemcheckbox', { name: 'Grid' }).click();
      const links = cards(page, 'album');
      await expect(links.first()).toBeVisible();
      const hrefs = await links.evaluateAll((all) => all.map((a) => a.getAttribute('href')));
      expect(new Set(hrefs).size).toBe(hrefs.length);
    });
  });

  test('new releases: the page lists releases or says there are none', async ({ page, journey }) => {
    await journey.step('open /new-releases', () => page.goto('/new-releases'));
    await journey.step('heading, type chips and a result', async () => {
      await expect(page.getByRole('heading', { level: 1, name: 'New releases', exact: true })).toBeVisible();
      await expect(page.getByRole('navigation', { name: 'Release type' }).getByRole('link')).toHaveText(['All', 'Albums', 'Singles', 'EPs']);
      const card = page.locator('main article').first();
      const empty = page.getByRole('heading', { name: 'No new releases yet' });
      const more = page.getByRole('button', { name: 'Show more' });
      for (let hop = 0; hop < 5; hop++) {
        await expect(card.or(empty).or(more).first()).toBeVisible();
        if ((await card.isVisible()) || !(await more.isVisible())) break;
        await more.click();
      }
      await expect(card.or(empty)).toBeVisible();
    });
  });

  test('new releases: the top-bar bell opens What’s new', async ({ page, journey }) => {
    await page.goto('/home');
    await journey.step('open the bell', () => page.getByTestId('shell-topbar').getByRole('button', { name: /^What’s new/ }).click());
    await journey.step('both sections', async () => {
      const panel = page.getByRole('dialog', { name: 'What’s new' });
      await expect(panel.getByRole('heading', { name: 'New from artists you follow' })).toBeVisible();
      await expect(panel.getByRole('heading', { name: 'Requests ready to play' })).toBeVisible();
    });
  });

  test('covers: album hero and search tiles load real images', async ({ page, journey }) => {
    await journey.step('album hero', async () => {
      await page.goto(LOVER);
      await expectCovers(journey, 'album-hero', page.locator('main header.collection .cover img[data-testid="track-artwork"]'));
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

  test('every ready request is playable in full', async ({ page, journey }) => {
    await page.goto('/requests');
    const requests = await journey.step('read my requests', async () => {
      const session = await read<{ session_binding: string }>(page, '/v1/me/likes/session');
      const list = await read<{ requests: MemberRequest[] }>(page, '/v1/me/track-requests', { 'x-nntune-session-binding': session.body?.session_binding ?? '' });
      expect(list.status).toBe(200);
      return list.body?.requests ?? [];
    });
    expect.soft(requests.length, `the request list stops at ${REQUEST_LIST_MAX} rows, so older requests went unchecked`).toBeLessThan(REQUEST_LIST_MAX);
    const ready = requests.filter((request) => request.progress === 'ready');
    test.skip(!ready.length, 'this member has no ready request');
    test.setTimeout(120_000 + ready.length * 5_000);

    const unplayable: string[] = [];
    let album: string | undefined;
    await journey.step(`check ${ready.length} ready requests`, async () => {
      for (const { kind, mbid, title } of ready) {
        if (kind === 'recording') {
          const { status, body } = await read<Track>(page, `/v1/tracks/${mbid}`);
          if (!body?.available) unplayable.push(`unplayable: ${title}: ${body?.title ?? `HTTP ${status}`}`);
          continue;
        }
        const release = await read<Tracks>(page, `/v1/releases/${mbid}`);
        if (!release.body?.tracks.length) {
          unplayable.push(`unplayable: ${title}: no tracks (HTTP ${release.status})`);
          continue;
        }
        const shown = await read<Tracks>(page, `/v1/release-groups/${mbid}`);
        const playable = shown?.body?.tracks.filter((track) => track.available) ?? [];
        const recordings = new Set(playable.map((track) => track.mbid));
        const titles = new Set(playable.map((track) => titleKey(track.title)));
        const missing = release.body.tracks.filter((track) => !recordings.has(track.mbid) && !titles.has(titleKey(track.title))).map((track) => track.title);
        const failed = shown.body ? '' : ` (album page: HTTP ${shown.status})`;
        if (missing.length) unplayable.push(`unplayable: ${title}: ${missing.join(' | ')}${failed}`);
        if (playable.length) album ??= `/album/${mbid}`;
      }
    });
    await journey.attach('ready-requests', { listed: requests.length, ready: ready.length, unplayable });
    expect.soft(unplayable, ['every track of a ready request has a playable match', ...unplayable].join('\n')).toEqual([]);

    const path = album;
    if (path) await journey.step('play a track from a ready album', () => playAlbum(page, path));
  });
});
