import { expect, test } from '@playwright/test';
import { albums, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';

test.describe('saves and playlists made before the library listing loads', () => {
	const binding = `${'a'.repeat(42)}A`;
	const SAVED_KEY = 'nntune.library.saved.v1.';

	test.beforeEach(async ({ page }) => {
		await installCatalogueMocks(page);
		await page.route('**/api/library', (route) => route.fulfill({ json: [], headers: { 'x-nntune-session-binding': binding } }));
	});

	test('an album saved before any library visit is still there on /library', async ({ page }) => {
		await page.goto(`/album/${albums[0].mbid}`);
		await page.getByRole('button', { name: 'Save to Your Library' }).click();
		await expect.poll(() => page.evaluate((base) => Object.keys(localStorage).some((key) => key.startsWith(base)), SAVED_KEY)).toBe(true);
		await page.goto('/library');
		await expect(page.getByRole('main').getByText(albums[0].title)).toBeVisible();
		await expect(page.getByText('Nothing saved here yet.')).toHaveCount(0);
	});

	test('a playlist made on the tracks page opens, persists and takes a track from the row menu', async ({ page }) => {
		const track = tracks[0];
		const listing = Promise.withResolvers<void>();
		await page.route('**/api/library', async (route) => {
			await listing.promise;
			await route.fulfill({ json: [{ id: track.mbid, title: track.title, artist: track.artist }], headers: { 'x-nntune-session-binding': binding } });
		});
		await page.goto('/library/tracks');
		await page.getByRole('button', { name: 'Create', exact: true }).click();
		await page.getByRole('menuitem', { name: 'New playlist' }).click();
		await page.getByRole('dialog').getByLabel('Name').fill('Road trip');
		await page.getByRole('dialog').getByRole('button', { name: 'Create' }).click();
		await expect(page.getByRole('heading', { name: 'Road trip' })).toBeVisible();
		listing.resolve();

		await page.goto('/library/tracks');
		await page.getByTestId('track-more').first().click();
		await page.getByRole('menuitem', { name: /^Add to playlist/ }).click();
		await page.getByRole('menuitem', { name: 'Road trip' }).click();
		await page.goto('/library');
		await page.getByRole('main').getByText('Road trip').click();
		await expect(page.getByRole('list', { name: 'Road trip tracks' })).toContainText(track.title);
	});
});
