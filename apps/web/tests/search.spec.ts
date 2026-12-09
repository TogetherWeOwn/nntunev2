import AxeBuilder from '@axe-core/playwright';
import { expect, test } from '@playwright/test';
import { albums, artists } from './fixtures/catalogue-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

test('typing searches after a pause, keeps the field, and chips pick the type', async ({ page }) => {
	await installSearchMocks(page);
	const searches: string[] = [];
	page.on('request', (request) => { if (new URL(request.url()).pathname === '/v1/search') searches.push(new URL(request.url()).search); });
	await page.goto('/search');
	const main = page.getByRole('main');
	const field = main.getByRole('combobox', { name: 'Search songs, artists and albums' });
	await expect(main.getByRole('heading', { name: 'Albums in your library' })).toBeVisible();
	await expect(main.getByRole('link', { name: artists[0].name })).toHaveAttribute('href', `/artist/${artists[0].mbid}`);

	await field.pressSequentially('Fjord', { delay: 30 });
	await expect(page).toHaveURL('/search?q=Fjord');
	await expect(main.getByRole('status')).toHaveText('7 results for “Fjord”.');
	await expect(field).toHaveValue('Fjord');
	expect(searches).toEqual(['?q=Fjord&limit=10']);
	await expect(main.getByRole('heading', { name: 'Top result' })).toBeVisible();
	await expect(main.getByRole('link', { name: 'Fjord Ensemble' }).first()).toHaveAttribute('href', `/artist/${artists[2].mbid}`);
	await expect(main.getByRole('link', { name: 'Low Tide' })).toHaveAttribute('href', `/album/${albums[5].mbid}`);
	await expect(main.getByRole('list', { name: 'Songs' }).getByRole('listitem')).toHaveCount(4);

	await field.press('Escape');
	await main.getByRole('navigation', { name: 'Result type' }).getByRole('link', { name: 'Songs' }).click();
	await expect(page).toHaveURL('/search?q=Fjord&type=songs');
	await expect(main.getByRole('link', { name: 'Songs' })).toHaveAttribute('aria-current', 'page');
	expect(searches.at(-1)).toBe('?q=Fjord&type=track&limit=25');
	await expect(main.getByRole('list', { name: 'Songs' }).getByRole('button', { name: 'Request Static Bloom' })).toBeVisible();
	await expect(main.getByRole('button', { name: '1. Play Static Bloom', exact: true })).toHaveCount(0);
	await expect(main.getByRole('button', { name: '3. Play Low Tide', exact: true })).toBeVisible();

	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('typeahead lists artists first, works by keyboard, and Enter without a pick runs the search', async ({ page }) => {
	await installSearchMocks(page);
	await page.goto('/search');
	const field = page.getByRole('main').getByRole('combobox', { name: 'Search songs, artists and albums' });
	const listbox = page.getByRole('listbox', { name: /suggestions/ }).last();
	await expect(field).toHaveAttribute('aria-expanded', 'false');
	await field.pressSequentially('fjo');
	await expect(field).toHaveAttribute('aria-expanded', 'true');
	await expect(field).toHaveAttribute('aria-controls', (await listbox.getAttribute('id')) ?? '');
	await expect(listbox.getByRole('option').first()).toHaveText(/Fjord Ensemble\s*Artist/);
	await field.press('Escape');
	await expect(field).toHaveAttribute('aria-expanded', 'false');
	await field.press('ArrowDown');
	await expect(field).toHaveAttribute('aria-expanded', 'false');
	await field.pressSequentially('r');
	await expect(field).toHaveAttribute('aria-expanded', 'true');
	await field.press('ArrowDown');
	await expect(field).toHaveAttribute('aria-activedescendant', /-0$/);
	await field.press('Enter');
	await expect(page).toHaveURL(`/artist/${artists[2].mbid}`);
});

test('recent searches are device-local, clearable, and a miss says so', async ({ page }) => {
	await installSearchMocks(page, { recent: ['Fjord', 'Mira'] });
	await page.goto('/search');
	const recent = page.getByRole('group', { name: 'Recent searches' });
	await expect(recent.getByRole('link', { name: 'Mira' })).toHaveAttribute('href', '/search?q=Mira');
	await recent.getByRole('button', { name: 'Remove Fjord from recent searches' }).click();
	await expect(recent.getByRole('link')).toHaveText('Mira');
	await recent.getByRole('button', { name: 'Clear all' }).click();
	await expect(recent).toHaveCount(0);

	await page.goto('/search?q=zzzz&type=albums');
	await expect(page.getByText('No albums for “zzzz”')).toBeVisible();
	await expect(page.getByRole('main').getByRole('status')).toHaveText('0 results for “zzzz”.');
});

test('an empty library gets a plain empty state', async ({ page }) => {
	await installSearchMocks(page, { library: false });
	await page.goto('/search');
	await expect(page.getByRole('link', { name: 'Request music' })).toHaveAttribute('href', '/requests');
});

test('a failed search shows its error reference and can be retried', async ({ page }) => {
	await installSearchMocks(page);
	let failing = true;
	await page.route('**/v1/search*', (route) => failing
		? route.fulfill({ status: 503, headers: { 'x-request-id': '0123456789abcdef' }, json: { code: 'unavailable', message: 'down', retryable: true } })
		: route.fallback());
	await page.goto('/search?q=Fjord');
	const alert = page.getByRole('alert').filter({ hasText: 'Search isn’t available right now.' });
	await expect(alert.getByText('0123456789abcdef')).toBeVisible();
	failing = false;
	await alert.getByRole('button', { name: 'Try again' }).click();
	await expect(page.getByRole('main').getByRole('status')).toHaveText('7 results for “Fjord”.');
});
