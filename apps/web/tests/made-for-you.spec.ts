import { expect, test, type Page } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { LIBRARY_SAVED_KEY } from '../src/lib/library/cache.js';
import { artists, tracks } from './fixtures/catalogue-mocks.js';
import { installHomeMocks } from './fixtures/home-mocks.js';

const playable = tracks.filter((track) => track.available);
const gone = tracks.filter((track) => !track.available);
const mix = (id: string, kind: string, title: string, subtitle: string, from: number, count: number, missing = 0) => ({
	id, kind, title, subtitle, tracks: playable.slice(from, from + count), missing: gone.slice(0, missing)
});
const body = { generated_for: '2026-12-09', week: '2026-W50', reason: null, mixes: [
	mix('daily-1', 'daily', 'Daily Mix 1', 'Aurora Signals, Mira Vale and more', 0, 6, 2),
	mix('daily-2', 'daily', 'Daily Mix 2', 'Paper Satellites and more', 2, 6),
	mix('daily-3', 'daily', 'Daily Mix 3', 'Fjord Ensemble and more', 4, 6),
	mix('discover', 'discover', 'Discover', 'New to you this week', 1, 7, 3),
	mix('release-radar', 'release_radar', 'Release Radar', 'Fresh from artists you follow', 3, 6),
	mix('on-repeat', 'on_repeat', 'On Repeat', 'Songs you can’t stop playing', 0, 5)
] };

type MixesRoute = { requests: URL[] };
async function mockMixes(page: Page, respond: () => { status?: number; json: unknown } = () => ({ json: body })): Promise<MixesRoute> {
	const seen: MixesRoute = { requests: [] };
	await page.route((url) => url.pathname === '/v1/me/mixes', (route) => {
		seen.requests.push(new URL(route.request().url()));
		return route.fulfill(respond());
	});
	return seen;
}
const stored = (page: Page) => page.evaluate((key) => JSON.parse(localStorage.getItem(`${key}.acct`) ?? '[]') as Array<{ id: string; kind: string; title: string; subtitle: string; trackIds?: string[] }>, LIBRARY_SAVED_KEY);
const mixItems = async (page: Page) => (await stored(page)).filter((item) => item.subtitle === 'Made for you');

test('Home, the hub and a mix page share one read, and saving a mix keeps one playlist', async ({ page }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	await installHomeMocks(page);
	const mixes = await mockMixes(page);

	await page.goto('/home');
	const shelf = page.getByRole('region', { name: 'Made for you' });
	await expect(shelf.getByRole('article')).toHaveCount(6);
	await expect(shelf.getByRole('link', { name: 'Daily Mix 1' })).toHaveAttribute('href', '/made-for-you/daily-1');
	await expect(shelf.getByRole('button', { name: /^Play / })).toHaveCount(0);
	await shelf.getByRole('link', { name: 'Show all Made for you' }).click();

	await expect(page).toHaveURL(/\/made-for-you$/);
	await expect(page.getByRole('heading', { level: 1, name: 'Made For You' })).toBeVisible();
	await expect(page.getByRole('region', { name: 'Daily Mixes' }).getByRole('article')).toHaveCount(3);
	await expect(page.getByRole('region', { name: 'More made for you' }).getByRole('article')).toHaveCount(3);
	await expect(page.getByRole('button', { name: 'Play Daily Mix 1' })).toHaveCount(1);
	await page.getByRole('link', { name: 'Daily Mix 1', exact: true }).click();

	await expect(page).toHaveURL(/\/made-for-you\/daily-1$/);
	await expect(page.getByRole('heading', { level: 1, name: 'Daily Mix 1' })).toBeVisible();
	await expect(page.getByText('Made for you', { exact: true })).toBeVisible();
	await expect(page.getByText('Aurora Signals, Mira Vale and more')).toBeVisible();
	await expect(page.getByText(/^6 songs, \d+ min$/)).toBeVisible();
	await expect(page.getByRole('list', { name: 'Daily Mix 1 tracks' }).getByRole('listitem')).toHaveCount(6);
	const missing = page.getByRole('region', { name: 'Not on NNTune yet' });
	await expect(missing.getByRole('listitem')).toHaveCount(2);
	await expect(missing.getByRole('button', { name: `Request ${gone[0]!.title}` })).toBeVisible();
	await expect(missing.getByRole('button', { name: /^Play / })).toHaveCount(0);

	// One read for all three pages, steered by the saved artists and nothing else.
	expect(mixes.requests).toHaveLength(1);
	expect(mixes.requests[0]!.searchParams.get('follow')).toBe(artists[1]!.mbid);

	const save = page.getByRole('button', { name: 'Save to Your Library' });
	await expect(save).toHaveAttribute('aria-pressed', 'false');
	await save.click();
	await expect(save).toHaveAttribute('aria-pressed', 'true');
	expect(await mixItems(page)).toMatchObject([{ kind: 'playlist', title: 'Daily Mix 1' }]);
	expect((await mixItems(page))[0]!.trackIds).toEqual(body.mixes[0]!.tracks.map((track) => track.mbid));

	await page.goBack();
	await page.getByRole('link', { name: 'Daily Mix 1', exact: true }).click();
	await expect(save).toHaveAttribute('aria-pressed', 'true');
	await save.click();
	await expect(save).toHaveAttribute('aria-pressed', 'false');
	await save.click();
	await expect(save).toHaveAttribute('aria-pressed', 'true');
	expect(await mixItems(page)).toHaveLength(1);
});

test('a member with little listening sees an empty hub and no Home shelf', async ({ page }) => {
	await installHomeMocks(page);
	await mockMixes(page, () => ({ json: { generated_for: '2026-12-09', week: '2026-W50', mixes: [], reason: 'no_history' } }));
	await page.goto('/home');
	await expect(page.getByRole('heading', { level: 1, name: /^Good / })).toBeVisible();
	await expect(page.getByRole('region', { name: 'Made for you' })).toHaveCount(0);
	await page.goto('/made-for-you');
	await expect(page.getByRole('heading', { name: 'Your mixes will show up here' })).toBeVisible();
	await expect(page.getByText('Play a few songs and we’ll start building them.')).toBeVisible();
	await expect(page.getByRole('link', { name: 'Find songs' })).toHaveAttribute('href', '/search');
});

test('an unknown mix says so, and a failed read can be retried', async ({ page }) => {
	await installHomeMocks(page);
	let calls = 0;
	await mockMixes(page, () => (++calls === 1 ? { status: 500, json: { code: 'internal', message: 'x', retryable: true } } : { json: body }));
	await page.goto('/made-for-you');
	await expect(page.getByRole('alert')).toContainText('Your mixes didn’t load');
	await page.getByRole('button', { name: 'Try again' }).click();
	await expect(page.getByRole('region', { name: 'Daily Mixes' }).getByRole('article')).toHaveCount(3);
	await page.goto('/made-for-you/nope');
	await expect(page.getByRole('heading', { name: 'We couldn’t find that mix' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Back to Made For You' })).toHaveAttribute('href', '/made-for-you');
});

// Screenshots: MFY_SHOTS=<dir> writes the hub, a mix page and the Home shelf at three widths.
const shotDir = process.env['MFY_SHOTS'];
const views = { desktop: { width: 1440, height: 900 }, foldable: { width: 720, height: 900 }, phone: { width: 390, height: 844 } } as const;

for (const [view, size] of Object.entries(views) as [keyof typeof views, { width: number; height: number }][]) {
	test.describe(`screenshots at ${view}`, () => {
		test.skip(!shotDir, 'set MFY_SHOTS to write screenshots');
		test.use({ viewport: size, colorScheme: 'dark' });
		test.beforeAll(() => mkdir(shotDir!, { recursive: true }));

		test(`made for you ${view}`, async ({ page }) => {
			await installHomeMocks(page);
			await mockMixes(page);
			const shoot = async (name: string) => {
				await page.evaluate(async () => {
					await document.fonts.ready;
					await Promise.all([...document.images].filter((img) => img.getClientRects().length).map((img) => img.decode().catch(() => undefined)));
				});
				await page.screenshot({ path: `${shotDir}/made-for-you-${name}-${view}.png` });
			};
			await page.goto('/home');
			await expect(page.getByRole('region', { name: 'Made for you' }).getByRole('article')).toHaveCount(6);
			await shoot('home-shelf');
			await page.goto('/made-for-you');
			await expect(page.getByRole('region', { name: 'Daily Mixes' }).getByRole('article')).toHaveCount(3);
			await shoot('hub');
			await page.goto('/made-for-you/daily-1');
			await expect(page.getByRole('region', { name: 'Not on NNTune yet' })).toBeVisible();
			await shoot('mix');
		});
	});
}
