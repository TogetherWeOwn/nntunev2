import { test, type Page } from '@playwright/test';
import { installApprovedDesignFixture } from '../fixtures/approved-design.js';
import { albums, artists, installCatalogueMocks } from '../fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from '../fixtures/playlist-mocks.js';
import { visualBinding } from '../fixtures/signed-in-visual.js';

const dir = process.env['SHOT_DIR'];
test.skip(!dir, 'set SHOT_DIR to write the library sidebar screenshots');
test.use({ colorScheme: 'dark', reducedMotion: 'reduce', viewport: { width: 1440, height: 900 } });

const savedItems = [
	...[0, 2, 4].map((n, i) => ({ kind: 'album', id: albums[n]!.mbid, title: albums[n]!.title, subtitle: albums[n]!.artist, artPath: albums[n]!.art_url, savedAt: 800 - i })),
	...[0, 1, 3].map((n, i) => ({ kind: 'artist', id: artists[n]!.mbid, title: artists[n]!.name, subtitle: '', artPath: `/v1/art/artist/${artists[n]!.mbid}/250`, savedAt: 700 - i })),
];
const playlistApi = () => new PlaylistApi({
	playlists: [
		{ id: 'late-night', name: 'Late night drive', updated_at: 600 },
		{ id: 'focus', name: 'Focus', updated_at: 500, folder_id: 'f1' },
		{ id: 'run', name: 'Morning run', updated_at: 400, folder_id: 'f1' }
	],
	folders: [{ id: 'f1', name: 'Workouts' }]
});

async function seed(page: Page, items: readonly unknown[]) {
	await page.evaluate((list) => {
		const context = sessionStorage.getItem('nntune.library.auth-context.v1');
		localStorage.setItem(`nntune.library.saved.v1.${context}`, JSON.stringify(list));
		localStorage.setItem(`nntune.library.favorites.v1.${context}`, JSON.stringify(['t1', 't2', 't3']));
	}, items);
	await page.evaluate((href) => {
		const link = document.createElement('a');
		link.href = href;
		document.body.append(link);
		link.click();
		link.remove();
	}, `/search?q=${Math.random().toString(36).slice(2)}`);
	await page.waitForURL('**/search?q=*');
}

test('library sidebar', async ({ page }) => {
	await installCatalogueMocks(page);
	await installApprovedDesignFixture(page);
	const api = playlistApi();
	await installPlaylistMocks(page, api);
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: visualBinding } }));
	await page.goto('/library/tracks');
	await page.getByTestId('library-list').waitFor();
	const shoot = async (name: string) => {
		await page.evaluate(() => document.fonts.ready);
		await page.waitForTimeout(400);
		await page.mouse.move(0, 0);
		await page.screenshot({ path: `${dir}/${name}.png` });
	};
	await seed(page, savedItems);
	await shoot('library-sidebar-desktop');
	await page.getByRole('button', { name: 'Filter albums' }).click();
	await shoot('library-sidebar-chip-desktop');
	await page.getByRole('button', { name: 'Clear filter' }).click();
	const viewAs = async (view: string) => {
		await page.getByRole('button', { name: /View as/ }).click();
		await page.getByRole('menuitemradio', { name: view, exact: true }).click();
	};
	await viewAs('Compact');
	await page.getByRole('button', { name: /Sort by/ }).click();
	await shoot('library-sidebar-compact-menu-desktop');
	await page.getByRole('menuitemradio', { name: 'Creator' }).click();
	await viewAs('List');
	await page.getByRole('button', { name: 'Create' }).click();
	await shoot('library-sidebar-create-desktop');
	await page.keyboard.press('Escape');
	await page.getByRole('button', { name: /Sort by/ }).click();
	await page.getByRole('menuitemradio', { name: 'Recents' }).click();
	await page.getByRole('button', { name: /^Workouts/ }).click();
	await shoot('library-sidebar-folder-desktop');
	api.playlists.clear();
	api.folders.clear();
	await seed(page, []);
	await page.reload();
	await page.getByRole('button', { name: 'Create', exact: true }).waitFor();
	await shoot('library-sidebar-empty-desktop');
	const again = playlistApi();
	for (const [id, row] of again.playlists) api.playlists.set(id, row);
	for (const [id, row] of again.folders) api.folders.set(id, row);
	await seed(page, savedItems);
	await page.reload();
	await page.getByRole('button', { name: 'Create', exact: true }).waitFor();
	await page.setViewportSize({ width: 900, height: 800 });
	await shoot('library-sidebar-collapsed-900');
});
