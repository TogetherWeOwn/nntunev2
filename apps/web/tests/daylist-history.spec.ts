import { expect, test, type Page, type Route } from '@playwright/test';
import { installHomeMocks } from './fixtures/home-mocks.js';
import { installPlaylistMocks } from './fixtures/playlist-mocks.js';

/** What the page says at one moment, so that two messages count together only if both are there at once. */
const says = (page: Page) => page.evaluate(() => {
	const shown = [...document.querySelectorAll<HTMLElement>('main .saved, [data-testid="toast"]')].filter((node) => node.checkVisibility());
	return shown.map((node) => node.innerText.replace(/\s+/g, ' ').trim());
});

test('a save that could not be checked no longer says it failed once its playlist is opened from the history', async ({ page }) => {
	await installHomeMocks(page);
	const api = await installPlaylistMocks(page);
	const save = page.getByRole('button', { name: 'Save as playlist' }), view = page.getByRole('link', { name: 'View playlist' });
	await page.goto('/daylist');
	await save.click();
	await view.click();
	await expect(page).toHaveURL(/\/playlist\/p1$/);
	await page.goBack();
	await expect(view).toBeVisible();

	await page.route((url) => url.pathname === '/v1/me/playlists', async (route) => {
		if (route.request().method() === 'POST') await api.handle({ request: () => route.request(), fulfill: async () => {} } as unknown as Route);
		await route.abort();
	});
	await page.reload();
	await save.click();
	await expect.poll(() => says(page)).toEqual(['We couldn’t make that playlist.']);

	await page.goForward();
	await expect(page).toHaveURL(/\/playlist\/p1$/);
	await expect(page.getByRole('heading', { level: 1, name: /^Wednesday morning, / })).toBeVisible();
	await page.goBack();
	await expect(view).toHaveAttribute('href', '/playlist/p1');
	expect(await says(page)).toEqual(['Saved View playlist']);
	expect(api.playlists.size).toBe(1);
});
