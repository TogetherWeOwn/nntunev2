import { expect, test } from '@playwright/test';
import { AUTH_GENERATION_KEY } from '../src/lib/auth-fence.js';
import { albums, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';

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

	test('a playlist made from the rail opens and takes a track from the row menu', async ({ page }) => {
		const track = tracks[0];
		const api = new PlaylistApi();
		await installPlaylistMocks(page, api);
		await page.route('**/api/library', (route) => route.fulfill({ json: [{ id: track.mbid, title: track.title, artist: track.artist }], headers: { 'x-nntune-session-binding': binding } }));
		await page.goto('/library/tracks');
		await page.getByRole('button', { name: 'Create', exact: true }).click();
		await page.getByRole('menuitem', { name: 'Create a new playlist' }).click();
		await expect(page.getByRole('heading', { name: 'My playlist #1' })).toBeVisible();

		await page.goto('/library/tracks');
		await page.getByTestId('track-more').first().click();
		await page.getByRole('menuitem', { name: /^Add to playlist/ }).click();
		await page.getByRole('menuitem', { name: 'My playlist #1' }).click();
		await expect.poll(() => [...api.playlists.values()].map((row) => row.track_mbids)).toEqual([[track.mbid]]);
		await page.goto('/library');
		await page.getByRole('main').getByText('My playlist #1').click();
		await expect(page.getByRole('list', { name: 'My playlist #1 tracks' })).toContainText(track.title);
	});

	test('Edit details opens on a phone, where the rail is hidden', async ({ page }) => {
		const api = new PlaylistApi({ playlists: [{ id: 'p0', name: 'Late night drive' }] });
		await installPlaylistMocks(page, api);
		await page.setViewportSize({ width: 390, height: 844 });
		await page.goto('/playlist/p0');
		await page.getByRole('button', { name: 'Edit details' }).first().click();
		await expect(page.getByRole('dialog').getByLabel('Name')).toHaveValue('Late night drive');
	});

	test('Edit details leaves the cover alone when another account signs in while the name is saving', async ({ page, context }) => {
		const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p0', name: 'Late night drive', cover: true }] }));
		let saving = false;
		await page.route('**/v1/me/playlists/p0', (route) => {
			if (route.request().method() !== 'PATCH') return route.fallback();
			saving = true;
		});
		await page.goto('/playlist/p0');
		await page.getByRole('button', { name: 'Edit details' }).first().click();
		await page.getByRole('dialog').getByLabel('Name').fill('Night drive');
		await page.getByRole('button', { name: 'Remove photo' }).click();
		await page.getByRole('button', { name: 'Save' }).click();
		await expect.poll(() => saving).toBe(true);

		const other = await context.newPage();
		await other.route('**/other-tab', (route) => route.fulfill({ contentType: 'text/html', body: '' }));
		await other.goto('/other-tab');
		api.calls.length = 0;
		await other.evaluate((key) => localStorage.setItem(key, 'someone-else'), AUTH_GENERATION_KEY);
		await expect(page.getByText('Sign in to see this playlist.')).toBeVisible();
		await page.getByRole('link', { name: 'Your Library' }).first().click();
		await expect.poll(() => api.calls).toContain('GET /v1/me/playlists');
		expect(api.calls.filter((call) => !call.startsWith('GET'))).toEqual([]);
	});

	test('the name and View of a new copy leave the screen when another account signs in', async ({ page, context }) => {
		await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p0', name: 'Late night drive' }] }));
		await page.goto('/playlist/p0');
		const duplicate = async () => {
			await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).click();
			await page.getByRole('menuitem', { name: 'Duplicate' }).click();
		};
		await duplicate();
		await page.getByTestId('toast').getByRole('button', { name: 'View' }).click();
		await expect(page.getByRole('heading', { name: 'Late night drive (copy)' })).toBeVisible();

		await duplicate();
		await expect(page.getByText('Made Late night drive (copy) (copy)')).toBeVisible();
		const other = await context.newPage();
		await other.route('**/other-tab', (route) => route.fulfill({ contentType: 'text/html', body: '' }));
		await other.goto('/other-tab');
		await other.evaluate((key) => localStorage.setItem(key, 'someone-else'), AUTH_GENERATION_KEY);
		await expect(page.getByText('Sign in to see this playlist.')).toBeVisible();
		await expect(page.getByTestId('toast')).toHaveCount(0, { timeout: 2_000 });
	});
});
