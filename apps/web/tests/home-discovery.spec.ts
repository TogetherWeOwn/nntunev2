import { expect, test, type Page } from '@playwright/test';
import { albums, artists } from './fixtures/catalogue-mocks.js';
import { installHomeMocks } from './fixtures/home-mocks.js';

const rows = ['Zulu', 'Echo', 'Alpha', 'Delta', 'Bravo', 'Charlie'].map((title, i) => ({
	id: `recording-${i}`,
	title,
	artist: 'Example Artist'
}));

function discovery(page: Page) {
	return page.getByRole('region', { name: 'Discover your library' });
}

test('Home and Library open saved albums and preserve queue actions', async ({ page }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	await page.addInitScript(() => sessionStorage.setItem('nntune.library.auth-context.v1', 'saved-albums-test'));
	await page.route('**/api/library', (route) => route.fulfill({ json: [
		{ id: 'first', title: 'First Song', release: 'Glass Harbor' },
		{ id: 'second', title: 'Second Song', release: 'Low Tide' }
	] }));
	const primary = page.getByRole('navigation', { name: 'Primary', exact: true });
	const home = primary.getByRole('link', { name: 'Home', exact: true });
	const main = page.getByRole('main');
	const albums = main.getByRole('heading', { name: 'All albums' });
	const panel = page.getByTestId('right-panel');
	const close = panel.getByRole('button', { name: 'Close queue panel' });
	const queue = main.getByRole('button', { name: 'Queue', exact: true });

	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(2);
	await home.click();
	await discovery(page).getByRole('link', { name: 'Show all Discover your library' }).click();
	await expect(main.getByRole('heading', { name: 'Your Library', level: 1 })).toBeVisible();
	await main.getByRole('link', { name: 'All tracks' }).click();
	await expect(page.getByTestId('library-item')).toHaveCount(2);
	await home.click();
	await page.goto('/library/tracks?view=albums');
	await expect(albums).toBeVisible();
	await expect(close).toBeVisible();
	await close.press('Escape');
	await expect(queue).toBeFocused();
	await queue.click();
	await main.getByRole('button', { name: 'Tracks', exact: true }).click();
	await expect(page.getByTestId('library-item')).toHaveCount(2);
	await page.goto('/library/tracks?view=albums');
	await expect(albums).toBeVisible();
	await main.getByRole('button', { name: 'Play Glass Harbor' }).click();
	await expect(panel.getByRole('button', { name: 'First Song' })).toHaveAttribute('aria-current', 'true');
	await main.getByRole('button', { name: 'Select', exact: true }).click();
	await main.getByRole('checkbox', { name: 'Select Low Tide' }).check();
	await main.getByRole('button', { name: 'Add to queue', exact: true }).click();
	await expect(panel.getByRole('button', { name: 'Second Song' })).toBeVisible();
	await main.getByRole('button', { name: 'Like', exact: true }).click();
	await expect(main.getByRole('region', { name: 'Favorites', exact: true }).getByRole('button', { name: 'Second Song' })).toBeVisible();
});

test('Home previews catalogue rows as cards in order and links to Search', async ({ page }) => {
	await page.addInitScript(() => {
		const context = 'home-discovery-test';
		sessionStorage.setItem('nntune.library.auth-context.v1', context);
		localStorage.setItem(`nntune.library.favorites.v1.${context}`, JSON.stringify(['recording-5']));
		localStorage.setItem(`nntune.library.recent-finds.v1.${context}`, JSON.stringify(['Charlie']));
	});
	let catalogueRequests = 0;
	await page.route('**/api/library', (route) => {
		catalogueRequests++;
		return route.fulfill({ json: rows });
	});
	await page.route('**/v1/search*', (route) => route.fulfill({ json: { query: 'Example Artist', artists: [], albums: [], tracks: [] } }));
	await page.goto('/home');

	const shelf = discovery(page);
	await expect(page.getByRole('heading', { level: 1, name: /^Good (morning|afternoon|evening)$/ })).toBeVisible();
	await expect(page.getByRole('list', { name: 'Quick access' }).getByRole('link', { name: 'Liked songs' })).toHaveAttribute('href', '/library/liked');
	await expect(shelf.getByRole('article')).toHaveCount(rows.length);
	for (const [i, row] of rows.entries()) {
		const card = shelf.getByRole('article').nth(i);
		await expect(card).toContainText(row.title);
		await expect(card).toContainText(row.artist);
		await expect(card.getByRole('link')).toHaveAttribute('href', `/library?track=${row.id}&t=0`);
	}
	await expect(shelf.getByRole('link', { name: 'Show all Discover your library' })).toHaveAttribute(
		'href',
		'/library'
	);
	await expect(page.getByRole('region', { name: 'Liked tracks' }).getByRole('link', { name: 'All favorites' })).toHaveAttribute(
		'href',
		'/library/liked'
	);
	await expect(
		page.getByRole('region', { name: 'Recent searches' }).getByRole('link', { name: 'Charlie' })
	).toHaveAttribute('href', '/search?q=Charlie');
	expect(catalogueRequests).toBe(1);
	await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Search', exact: true }).click();
	await expect(page).toHaveURL(/\/search$/);

	const main = page.getByRole('main');
	const topBarSearch = page
		.getByTestId('shell-topbar')
		.getByRole('search', { name: 'Top bar', exact: true });
	const field = main.getByRole('searchbox', { name: 'Search songs, artists and albums' });
	await expect(page.getByRole('search')).toHaveCount(2);
	await expect(topBarSearch).toBeVisible();
	await expect(field).toBeVisible();
	await expect(main.getByRole('group', { name: 'Recent searches' }).getByRole('link', { name: 'Charlie' })).toHaveAttribute(
		'href', '/search?q=Charlie'
	);

	const topBarField = topBarSearch.getByRole('searchbox', { name: 'Search', exact: true });
	await topBarField.fill('Example Artist');
	await topBarField.press('Enter');
	await expect(page).toHaveURL('/search?q=Example%20Artist');
	await expect(field).toHaveValue('Example Artist');
	await expect(main.getByRole('status')).toHaveText('0 results for “Example Artist”.');
});

for (const { status, message, action } of [
	{ status: 200, message: 'Your library is empty.', action: ['Open Your Library', '/library'] },
	{ status: 401, message: 'Sign in to see your library.', action: ['Sign in', '/login'] },
	{ status: 403, message: 'You do not have access to this library.' },
	{ status: 404, message: 'Your library is not available yet.' }
]) {
	test(`Home shows an honest discovery state for catalogue response ${status}`, async ({ page }) => {
		await page.route('**/api/library', (route) => route.fulfill({ status, json: [] }));
		await page.goto('/home');

		const shelf = discovery(page);
		await expect(shelf.getByText(message, { exact: false })).toBeVisible();
		await expect(shelf.getByRole('article')).toHaveCount(0);
		await expect(shelf.getByRole('button', { name: 'Retry' })).toHaveCount(0);
		if (action) {
			await expect(shelf.getByRole('link', { name: action[0] })).toHaveAttribute('href', action[1]);
		} else {
			await expect(shelf.getByRole('link')).toHaveCount(0);
		}
	});
}

test('Home keeps scoped recent searches hidden until a successful Retry', async ({ page }) => {
	const context = 'home-discovery-retry';
	const key = `nntune.library.recent-finds.v1.${context}`;
	const recent = page.getByRole('region', { name: 'Recent searches' });
	await page.addInitScript(({ context, key }) => {
		sessionStorage.setItem('nntune.library.auth-context.v1', context);
		localStorage.setItem(key, JSON.stringify(['Zulu & Echo']));
	}, { context, key });
	const deliverHistoryChange = (query: string) => page.evaluate(({ key, query }) => {
		localStorage.setItem(key, JSON.stringify([query]));
		window.dispatchEvent(new StorageEvent('storage', { key, storageArea: localStorage }));
	}, { key, query });
	const shelf = discovery(page);
	await page.route('**/api/library', (route) => route.fulfill({ json: [rows[0]] }));
	await page.route(
		'**/api/library',
		async (route) => {
			await expect(shelf.getByRole('status')).toHaveText('Loading your library…');
			await expect(shelf.getByRole('article')).toHaveCount(0);
			await expect(shelf.getByRole('link', { name: 'Search your library' })).toHaveCount(0);
			await expect(recent).toHaveCount(0);
			await deliverHistoryChange('Pending query');
			await expect(recent).toHaveCount(0);
			await route.fulfill({ status: 503, body: '' });
		},
		{ times: 1 }
	);
	await page.goto('/home');

	await expect(shelf.getByRole('alert')).toContainText('Could not load your library');
	await expect(shelf.getByRole('article')).toHaveCount(0);
	await expect(shelf.getByRole('link', { name: 'Search your library' })).toHaveCount(0);
	await expect(recent).toHaveCount(0);
	await deliverHistoryChange('Retry & match');
	await expect(recent).toHaveCount(0);

	await shelf.getByRole('button', { name: 'Retry' }).click();
	await expect(shelf.getByRole('link', { name: 'Zulu', exact: true })).toBeVisible();
	await expect(shelf.getByRole('alert')).toHaveCount(0);
	await expect(recent.getByRole('link', { name: 'Retry & match' })).toHaveAttribute(
		'href', '/search?q=Retry%20%26%20match'
	);
	await deliverHistoryChange('Updated query');
	await expect(recent.getByRole('link')).toHaveText('Updated query');
});

test('Home links saved items, albums and artists to their pages and falls back without a release group', async ({ page }) => {
	await installHomeMocks(page);
	await page.goto('/home');
	const quick = page.getByRole('list', { name: 'Quick access' });
	await expect(quick.getByRole('link')).toHaveCount(8);
	await expect(quick.getByRole('link', { name: albums[2]!.title }).first()).toHaveAttribute('href', `/album/${albums[2]!.mbid}`);
	await expect(quick.getByRole('link', { name: artists[1]!.name })).toHaveAttribute('href', `/artist/${artists[1]!.mbid}`);
	await expect(quick.getByRole('link', { name: 'Late night drive' })).toHaveAttribute('href', '/playlist/late');
	await expect(page.getByRole('region', { name: 'Recently played' }).getByRole('article')).toHaveCount(5);
	const shelf = page.getByRole('region', { name: 'Albums in your library' });
	await expect(shelf.getByRole('link', { name: albums[0]!.title })).toHaveAttribute('href', `/album/${albums[0]!.mbid}`);
	await expect(shelf.getByRole('link', { name: albums.at(-1)!.title })).toHaveAttribute('href', `/library?album=${albums.at(-1)!.title.replaceAll(' ', '+')}`);
	await expect(page.getByRole('region', { name: 'Artists in your library' }).getByRole('link', { name: artists[0]!.name })).toHaveAttribute('href', `/artist/${artists[0]!.mbid}`);
});
