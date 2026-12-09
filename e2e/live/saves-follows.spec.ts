import { readFile } from 'node:fs/promises';
import { expect, liveSuite, LOVER, test } from './fixtures.js';

const shots = process.env.NNTUNE_LIVE_SHOTS ?? '/tmp/nnt/shots';
const sizes = [['desktop', 1440, 900], ['foldable', 884, 1104], ['phone', 390, 844]] as const;
type Item = { kind: string; id: string; pinned_at: number | null };
const library = async (request: import('@playwright/test').APIRequestContext) =>
  ((await (await request.get('/v1/me/library')).json()) as { items: Item[] }).items;

liveSuite('live saves and follows', () => {
  for (const [name, width, height] of sizes) {
    test(`account library at ${name}: save, follow, pin, and a fresh browser sees them`, async ({ page, browser, journey }) => {
      await page.setViewportSize({ width, height });
      const albumId = LOVER.split('/').pop()!;
      const save = page.getByRole('button', { name: 'Save to Your Library' });
      const follow = page.getByRole('button', { name: /^(Follow|Following)$/ });
      const shot = (label: string) => (shots ? page.screenshot({ path: `${shots}/${label}-${name}.png` }) : Promise.resolve());
      const before = await library(page.request);
      const hadAlbum = before.some((item) => item.kind === 'album' && item.id === albumId);

      await page.goto(LOVER);
      await expect(save).toBeEnabled();
      const artistHref = await page.locator('main a[href^="/artist/"]').first().getAttribute('href');
      const artistId = artistHref!.split('/').pop()!;
      const hadArtist = before.some((item) => item.kind === 'artist' && item.id === artistId);
      try {
        await journey.step('save the album', async () => {
          if ((await save.getAttribute('aria-pressed')) !== 'true') await save.click();
          await expect(save).toHaveAttribute('aria-pressed', 'true');
          await shot('album-saved');
        });
        await journey.step('follow the artist', async () => {
          await page.goto(artistHref!);
          await expect(follow).toBeVisible();
          if ((await follow.getAttribute('aria-pressed')) !== 'true') await follow.click();
          await expect(follow).toHaveAttribute('aria-pressed', 'true');
          await expect(follow).toHaveAttribute('aria-label', 'Following');
          await shot('artist-following');
        });
        await journey.step('both are on the account', async () => {
          const items = await library(page.request);
          expect(items).toContainEqual(expect.objectContaining({ kind: 'album', id: albumId }));
          expect(items).toContainEqual(expect.objectContaining({ kind: 'artist', id: artistId }));
          await journey.attach('account-library-ids', items.map(({ kind, id, pinned_at }) => ({ kind, id, pinned: pinned_at !== null })));
        });
        await journey.step('a fresh browser with the same sign-in but no stored data sees them', async () => {
          const { cookies } = JSON.parse(await readFile(process.env.NNTUNE_LIVE_STATE!, 'utf8')) as { cookies: object[] };
          const fresh = await browser.newContext({ storageState: { cookies, origins: [] } as never, viewport: { width, height } });
          try {
            const other = await fresh.newPage();
            await other.goto('/library');
            await expect(other.locator('main article a.title[href="' + LOVER + '"]')).toBeVisible();
            await expect(other.locator('main article a.title[href="' + artistHref + '"]')).toBeVisible();
            if (shots) await other.screenshot({ path: `${shots}/library-fresh-browser-${name}.png` });
            await other.getByRole('button', { name: /^Pin .* to top$/ }).first().click({ force: true });
            await expect.poll(async () => (await library(other.request)).some((item) => item.pinned_at !== null)).toBe(true);
            await other.reload();
            await expect(other.getByRole('button', { name: /^Unpin / }).first()).toBeAttached();
            if (shots) await other.screenshot({ path: `${shots}/library-pinned-${name}.png` });
            await other.getByRole('button', { name: /^Unpin / }).first().click({ force: true });
            await expect.poll(async () => (await library(other.request)).every((item) => item.pinned_at === null)).toBe(true);
          } finally {
            await fresh.close();
          }
        });
        await journey.step('Following shows on the artist card in search', async () => {
          await page.goto('/search?q=Taylor%20Swift');
          await expect(page.locator('main article').filter({ has: page.locator(`a.title[href="${artistHref}"]`) }).getByRole('button', { name: /Follow/ }).first()).toHaveAttribute('aria-pressed', 'true');
          await shot('search-following');
        });
      } finally {
        await page.goto(artistHref!);
        if (!hadArtist && (await follow.getAttribute('aria-pressed')) === 'true') await follow.click();
        await page.goto(LOVER);
        if (!hadAlbum && (await save.getAttribute('aria-pressed')) === 'true') await save.click();
        await expect.poll(async () => {
          const items = await library(page.request);
          return [hadAlbum, hadArtist].map((had, i) => had || !items.some((item) => item.id === [albumId, artistId][i]));
        }).toEqual([true, true]);
      }
    });
  }
});
