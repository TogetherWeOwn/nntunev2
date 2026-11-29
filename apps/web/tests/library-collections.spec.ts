import { expect, test, type Page } from '@playwright/test';

const mbid = (i: number) => `11111111-1111-4111-8111-${String(i).padStart(12, '0')}`;
const artPath = `/v1/releases/${mbid(1)}/art`;
const cafe = { mbid: mbid(1), title: 'Café', artist: 'North', art_url: artPath, release_type: 'Album' };
const single = { mbid: mbid(2), title: 'Loose Track', release_type: 'Single' };
const tracks = ['Track One', 'Track Two'].map((title, i) => ({ id: 'track-a', occurrence_key: `job:${i + 1}`, title }));
const typeButton = (page: Page, name: string) => page.getByRole('group', { name: 'Library type' }).getByRole('button', { name, exact: true });
const controls = (page: Page) => ({
	choose: (name: string) => typeButton(page, name).click(),
	region: page.getByRole('region', { name: 'Library collections' })
});
const crossTabReset = (page: Page) => page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'nntune.library.auth-transition.v1' })));

test('browses member collections without changing track selection or queue', async ({ page }) => {
	await page.setViewportSize({ width: 360, height: 900 });
	await page.route('**/api/library', (route) => route.fulfill({ json: tracks }));
	await page.route('**/v1/releases', (route) => route.fulfill({ json: [{ ...cafe, mbid: mbid(3), title: 'Élan', art_url: null }, cafe, single,
		...Array.from({ length: 47 }, (_, i) => ({ ...single, mbid: mbid(i + 4), release_type: 'EP' }))] }));
	await page.route('**/v1/artists', (route) => route.fulfill({ json: Array.from({ length: 50 }, (_, i) => ({ mbid: mbid(i + 1), name: `Artist ${i + 1}` })) }));
	await page.route(`**${artPath}`, (route) => route.fulfill({ status: 404 }));
	await page.goto('/library');
	const trackRows = page.getByTestId('library-item'), queue = page.getByTestId('queue-item'), meter = page.getByTestId('usage-meter');
	await expect(trackRows).toHaveCount(2);
	await trackRows.first().getByRole('checkbox').check();
	await page.getByRole('button', { name: 'Append selected', exact: true }).click();
	await expect(queue).toHaveText(/Track One/);
	const queued = await queue.elementHandle();
	const { choose, region } = controls(page), rows = region.getByRole('listitem');
	await Promise.all([page.waitForResponse((response) => response.url().endsWith(artPath) && response.status() === 404), choose('All collections')]);
	await expect(rows).toHaveCount(52);
	await expect(trackRows.first()).toBeHidden();
	await expect(meter).toHaveCount(1);
	await choose('Artists');
	await expect(rows).toHaveText(Array.from({ length: 50 }, (_, i) => new RegExp(`Artist ${i + 1}\\s*Artist`)));
	await choose('Albums');
	await expect(region.getByRole('heading', { name: 'All albums' })).toBeVisible();
	await expect(region.getByRole('list')).toHaveCSS('display', 'grid');
	const view = region.getByRole('combobox', { name: 'Collection view' });
	await view.selectOption('list');
	await region.getByRole('combobox', { name: 'Sort collections' }).selectOption('title');
	await expect(rows).toHaveText([/Café/, /Élan/]);
	await region.getByRole('searchbox').fill('Café');
	await expect(rows).toHaveText([/Café/]);
	const row = await rows.elementHandle(), comfortable = (await rows.boundingBox())!.height;
	await page.getByRole('combobox', { name: 'Density' }).selectOption('compact');
	await expect.poll(async () => (await rows.boundingBox())!.height).toBeLessThan(comfortable);
	await view.selectOption('grid');
	await expect(region.getByRole('list')).toHaveCSS('display', 'grid');
	await expect(rows.locator('img')).toHaveAttribute('src', '/placeholder-artwork.svg');
	expect(await rows.evaluate((node, original) => node === original, row)).toBe(true);
	await choose('Tracks');
	await expect(trackRows.first().getByRole('checkbox')).toBeChecked();
	await expect(queue).toHaveText(/Track One/);
	expect(await queue.evaluate((node, original) => node === original, queued)).toBe(true);
	await expect(meter).toHaveCount(1);
});

for (const { width, colorScheme, columns } of [
	{ width: 320, colorScheme: 'dark', columns: 2 },
	{ width: 1280, colorScheme: 'light', columns: 4 }
] as const) {
	test('Album cards fit at ' + width + 'px in ' + colorScheme + ' mode', async ({ page }) => {
		await page.setViewportSize({ width, height: 900 });
		await page.emulateMedia({ colorScheme });
		await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
		await page.route('**/v1/releases', (route) => route.fulfill({ json: Array.from({ length: 4 }, (_, index) => ({
			...cafe, mbid: mbid(index + 1), art_url: null, title: 'Album ' + (index + 1)
		})) }));
		await page.goto('/library');
		const { choose, region } = controls(page);
		await choose('Albums');
		const grid = region.getByRole('list');
		await expect(grid.getByRole('listitem')).toHaveCount(4);
		expect(await grid.evaluate((el) => getComputedStyle(el).gridTemplateColumns.split(' ').length)).toBe(columns);
		expect(await grid.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
		const cover = await grid.locator('img').first().boundingBox();
		expect(cover).not.toBeNull();
		expect(cover!.width).toBeCloseTo(cover!.height, 0);
	});
}

test('Albums shows a bounded favorites shelf for the current library', async ({ page }) => {
	const favorites = Array.from({ length: 5 }, (_, i) => ({ id: 'favorite-' + i, title: 'Favorite ' + (i + 1) }));
	await page.addInitScript((ids) => {
		const context = 'albums-favorites-fixture';
		sessionStorage.setItem('nntune.library.auth-context.v1', context);
		localStorage.setItem('nntune.library.favorites.v1.' + context, JSON.stringify(ids));
	}, favorites.map(({ id }) => id));
	await page.route('**/api/library', (route) => route.fulfill({ json: favorites }));
	await page.route('**/v1/releases', (route) => route.fulfill({ json: [cafe] }));
	await page.goto('/library');

	const { choose } = controls(page);
	const showFavorites = page.getByRole('link', { name: 'Show favorites', exact: true });
	const shelf = page.getByRole('region', { name: 'Favorites', exact: true }).filter({ has: showFavorites });
	await expect(shelf).toHaveCount(0);
	await choose('Albums');
	await expect(showFavorites).toHaveAttribute('href', '/library/liked');
	await expect(shelf.getByRole('listitem')).toHaveText(favorites.slice(0, 4).map(({ title }) => title));
	await shelf.getByRole('button', { name: 'Favorite 1', exact: true }).click();
	await expect(page.getByTestId('queue-item')).toContainText('Favorite 1');
	await expect(page.locator('audio')).toHaveCount(0);

	await page.route('**/api/library', (route) => route.fulfill({ status: 401 }));
	await crossTabReset(page);
	await expect(shelf).toHaveCount(0);
});

test('retries collection reads and renders single, empty and sign-in states', async ({ page }) => {
	await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
	let requests = 0;
	await page.route('**/v1/releases', (route) => route.fulfill(++requests === 1 ? { status: 503, json: {} } : { json: [single] }));
	await page.route('**/v1/artists', (route) => route.fulfill({ json: [{ mbid: mbid(1), name: 'North' }] }));
	await page.goto('/library');
	const { choose, region } = controls(page);
	await choose('Albums');
	await expect(region.getByRole('alert')).toContainText('Could not load');
	await region.getByRole('button', { name: 'Retry collections' }).click();
	await expect(region.getByRole('status')).toHaveText('No albums in the loaded results.');
	await choose('Artists');
	await region.getByRole('searchbox').fill('No matching collection');
	await region.getByRole('button', { name: 'Clear collection search' }).press('Enter');
	await expect(region.getByRole('searchbox')).toBeFocused();
	await expect(region.getByRole('listitem')).toHaveText([/North/]);
	await page.route('**/v1/releases', (route) => route.fulfill({ status: 401, json: {} }));
	await choose('All collections');
	await expect(region.getByRole('link', { name: 'Sign in' })).toBeVisible();
});

for (const boundary of [401, 403, 'cross-tab', 'filter'] as const) {
	test(`withholds collection rows across ${boundary}`, async ({ page }) => {
		const tracksStatus = Promise.withResolvers<number>();
		await page.route('**/api/library', async (route) => route.fulfill({ status: typeof boundary === 'number' ? await tracksStatus.promise : 200, json: [] }));
		await page.route('**/v1/artists', (route) => route.fulfill({ json: [{ mbid: mbid(1), name: 'North' }] }));
		await page.goto('/library');
		const late = await page.evaluateHandle(() => {
			const result = Promise.withResolvers<Response>(), original = window.fetch;
			let signal: AbortSignal | null | undefined;
			window.fetch = (url, init) => {
				if (!String(url).endsWith('/v1/releases')) return original(url, init);
				signal = init?.signal;
				return result.promise;
			};
			return { pending: () => Boolean(signal), aborted: () => signal?.aborted, reply: (body: unknown) => result.resolve(Response.json(body)) };
		});
		const { choose, region } = controls(page);
		await choose('Albums');
		if (typeof boundary === 'number') {
			await expect(page.getByRole('status').filter({ hasText: 'Loading your library…' })).toBeVisible();
			await expect(region).toHaveCount(0);
			tracksStatus.resolve(boundary);
			if (boundary === 401) {
				await expect(region.getByRole('link', { name: 'Sign in' })).toBeVisible();
			} else {
				await expect(page.getByRole('alert')).toHaveText('You do not have access to this library.');
				await expect(page.getByRole('link', { name: 'Sign in', exact: true })).toHaveCount(0);
			}
			expect(await late.evaluate((read) => read.pending())).toBe(false);
			const retryStarted = Promise.withResolvers<void>();
			const retryReady = Promise.withResolvers<void>();
			await page.route('**/api/library', async (route) => {
				retryStarted.resolve();
				await retryReady.promise;
				await route.fulfill({ json: [] });
			});
			try {
				const retry = page.getByRole('button', { name: 'Retry', exact: true });
				await expect(retry).toBeVisible();
				await retry.press('Enter');
				await retryStarted.promise;
				await expect(page.getByRole('status').filter({ hasText: 'Loading your library…' })).toBeVisible();
				expect(await late.evaluate((read) => read.pending())).toBe(false);
			} finally {
				retryReady.resolve();
			}
			const albums = typeButton(page, 'Albums');
			await expect(albums).toBeVisible();
			await expect(albums).toBeFocused();
			await expect.poll(() => late.evaluate((read) => read.pending())).toBe(true);
			await late.evaluate((read, album) => read.reply([album]), cafe);
			await expect(region.getByRole('listitem')).toHaveText([/Café/]);
			return;
		}
		await region.getByRole('searchbox').fill('North');
		await expect.poll(() => late.evaluate((read) => read.pending())).toBe(true);
		if (boundary === 'cross-tab') await crossTabReset(page);
		if (boundary === 'filter') await choose('Artists');
		await expect.poll(() => late.evaluate((read) => read.aborted())).toBe(true);
		await late.evaluate((read, album) => read.reply([album]), cafe);
		if (boundary === 'filter') {
			await expect(region.getByRole('listitem')).toHaveText([/North/]);
		} else {
			await expect(region.getByRole('link', { name: 'Sign in' })).toBeVisible();
			await expect(region.getByRole('searchbox')).toHaveValue('');
			await expect(region.getByRole('listitem')).toHaveCount(0);
		}
	});
}
