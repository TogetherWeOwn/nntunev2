import { expect, test } from '@playwright/test';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';

test('renaming while the library is loading preserves the playlist description', async ({ page }) => {
	const api = await installPlaylistMocks(page, new PlaylistApi({
		playlists: [{ id: 'run', name: 'Morning run', description: 'Keep this note' }]
	}));
	const gate = Promise.withResolvers<void>();
	await page.route('**/v1/me/playlists', async (route) => {
		await gate.promise;
		await route.fulfill({ status: 500, json: { code: 'internal', message: 'failed' } });
	});
	await page.goto('/playlist/run');
	const sidebar = page.getByTestId('library-sidebar');
	await expect(sidebar.getByText('Loading playlists…')).toBeVisible();
	const edit = page.getByRole('main').getByRole('button', { name: 'Edit details' });
	await edit.click();
	const dialog = page.getByRole('dialog');
	await dialog.getByLabel('Name', { exact: true }).fill('Evening run');
	const saved = page.waitForResponse((response) =>
		response.request().method() === 'PATCH' && response.url().endsWith('/v1/me/playlists/run'));
	await dialog.getByRole('button', { name: 'Save', exact: true }).click();
	expect((await saved).request().postDataJSON()).toEqual({ name: 'Evening run' });
	expect(api.playlists.get('run')?.description).toBe('Keep this note');

	gate.resolve();
	await expect(sidebar.getByText('Playlists didn’t load')).toBeVisible();
	await edit.click();
	await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Evening run');
	await expect(dialog.getByLabel('Description')).toHaveValue('Keep this note');
});

test('publishing after a library failure updates the visibility and menu', async ({ page }) => {
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: 'A'.repeat(43) } }));
	const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'run', name: 'Morning run' }] }));
	await page.route('**/v1/me/playlists', (route) =>
		route.fulfill({ status: 500, json: { code: 'internal', message: 'failed' } }));
	await page.goto('/playlist/run');
	const sidebar = page.getByTestId('library-sidebar');
	await expect(sidebar.getByText('Playlists didn’t load')).toBeVisible();
	const main = page.getByRole('main');
	const menu = main.getByRole('button', { name: 'More options', exact: true }).first();
	await menu.click();
	await page.getByRole('menuitem', { name: /Make public/ }).click();
	await expect.poll(() => api.playlists.get('run')?.is_public).toBe(true);
	await expect(main.getByText('Public', { exact: true })).toBeVisible();
	await menu.click();
	await expect(page.getByRole('menuitem', { name: /Make private/ })).toBeVisible();
	await expect(sidebar.getByRole('button', { name: 'Reload playlists' })).toBeVisible();
});
