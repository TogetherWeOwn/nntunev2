import { expect, test, type Locator, type Page, type Route } from '@playwright/test';
import { installApprovedDesignFixture } from './fixtures/approved-design.js';
import { installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';
import { visualBinding } from './fixtures/signed-in-visual.js';

const fail = (route: Route) => route.abort();
const dialogStyles = '**/_app/immutable/assets/PlaylistDialogs.*.css';
const failure = (page: Page) => page.getByTestId('toast').filter({ hasText: 'We couldn’t open that. Try again, or reload the page.' });
const writes = (api: PlaylistApi) => api.calls.filter((call) => !call.startsWith('GET '));

async function openLibrary(page: Page, seed: ConstructorParameters<typeof PlaylistApi>[0] = { playlists: [{ id: 'run', name: 'Morning run' }] }) {
	const errors: Error[] = [];
	page.on('pageerror', (error) => errors.push(error));
	await installCatalogueMocks(page);
	await installApprovedDesignFixture(page);
	const api = await installPlaylistMocks(page, new PlaylistApi(seed));
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: visualBinding } }));
	await page.goto('/library');
	const firstPlaylist = seed.playlists?.[0];
	if (firstPlaylist) {
		await expect(page.getByTestId('library-sidebar').getByRole('link', { name: new RegExp(`^${firstPlaylist.name}`) })).toBeVisible();
	}
	await page.waitForLoadState('networkidle');
	return { api, errors };
}

async function chooseRowAction(page: Page, target: Locator, label: string) {
	await expect(page.locator('dialog.nt-playlist-dialog')).toHaveCount(0);
	await target.focus();
	await page.keyboard.press('Shift+F10');
	const item = page.getByRole('menuitem', { name: label, exact: true });
	await expect(item).toBeVisible();
	await item.click();
}

async function chooseCreateFolder(page: Page) {
	await expect(page.locator('dialog.nt-playlist-dialog')).toHaveCount(0);
	const create = page.getByRole('main').getByRole('button', { name: 'Create', exact: true });
	await create.focus();
	await page.keyboard.press('Enter');
	const item = page.getByRole('menuitem', { name: 'Create a playlist folder', exact: true });
	await expect(item).toBeVisible();
	await item.click();
	return create;
}

async function holdDialogStyles(page: Page, finish: (route: Route) => Promise<void>) {
	let release!: () => void;
	const held = new Promise<void>((resolve) => { release = resolve; });
	let started!: () => void;
	const inflight = new Promise<void>((resolve) => { started = resolve; });
	let done!: () => void;
	const settled = new Promise<void>((resolve) => { done = resolve; });
	let intercepted = false;
	const handler = async (route: Route) => {
		if (intercepted) {
			await route.continue();
			return;
		}
		intercepted = true;
		started();
		await held;
		try {
			await finish(route);
		} finally {
			done();
		}
	};
	await page.route(dialogStyles, handler);
	return {
		inflight,
		release: async () => {
			await page.unroute(dialogStyles, handler);
			release();
			await settled;
		}
	};
}

test('creating a folder works by keyboard after the dialog fails to load twice', async ({ page }) => {
	const { api, errors } = await openLibrary(page);
	const create = page.getByRole('main').getByRole('button', { name: 'Create', exact: true });
	const choose = async () => {
		await page.keyboard.press('Enter');
		await expect(page.getByRole('menuitem', { name: 'Create a new playlist' })).toBeFocused();
		await page.keyboard.press('ArrowDown');
		await page.keyboard.press('Enter');
	};
	const assets = '**/_app/immutable/**';
	await page.route(assets, fail);
	await create.focus();
	for (let attempt = 0; attempt < 2; attempt++) {
		const failed = page.waitForEvent('requestfailed', { predicate: (request) => request.url().includes('/PlaylistDialogs.'), timeout: 5_000 });
		await choose();
		await failed;
		await expect(page.getByRole('dialog')).toHaveCount(0);
		await expect(create).toBeFocused();
	}
	expect(writes(api)).toEqual([]);

	await page.unroute(assets, fail);
	await choose();
	const dialog = page.getByRole('dialog', { name: 'Create folder' });
	await expect(dialog).toHaveCount(1);
	await expect(dialog.getByLabel('Name')).toBeFocused();
	await dialog.getByLabel('Name').fill('Workouts');
	await page.keyboard.press('Enter');
	await expect(page.getByTestId('library-sidebar').getByRole('button', { name: /^Workouts/ })).toHaveCount(1);
	await expect(dialog).toHaveCount(0);
	await expect(create).toBeFocused();
	expect(writes(api)).toEqual(['POST /v1/me/playlist-folders']);
	expect(errors).toEqual([]);
});

test('the browser asks before a page with an unsent playlist edit is left, and staying keeps the edits', async ({ page }) => {
	const { api, errors } = await openLibrary(page);
	const [first, second, third] = tracks.filter((track) => track.available);
	api.playlists.get('run')!.track_mbids = [first!.mbid, second!.mbid, third!.mbid];
	const { promise: answer, resolve: release } = Promise.withResolvers<void>();
	await page.route('**/v1/me/playlists/run/tracks/*', async (route) => {
		await answer;
		await route.fallback();
	});
	await page.getByTestId('library-sidebar').getByRole('link', { name: /^Morning run/ }).click();
	const songs = page.getByRole('list', { name: 'Morning run tracks' }).getByRole('listitem');
	await expect(songs).toHaveCount(3);
	for (const left of [2, 1]) {
		await songs.first().getByRole('button', { name: /^More options for/ }).click();
		await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
		await expect(songs).toHaveCount(left);
	}
	expect(writes(api)).toEqual([]);

	const asked = page.waitForEvent('dialog', { timeout: 5_000 });
	await page.evaluate(() => void setTimeout(() => location.reload()));
	const question = await asked;
	expect(question.type()).toBe('beforeunload');
	await question.dismiss();
	release();
	await expect.poll(() => writes(api)).toEqual([first, second].map((track) => `DELETE /v1/me/playlists/run/tracks/${track!.mbid}`));
	expect(api.playlists.get('run')!.track_mbids).toEqual([third!.mbid]);

	// Both are answered, so nothing asks now.
	await page.waitForLoadState('networkidle');
	const again: string[] = [];
	page.on('dialog', (dialog) => {
		again.push(dialog.type());
		void dialog.accept();
	});
	await page.reload();
	await expect(songs).toHaveCount(1);
	expect(again).toEqual([]);
	expect(errors).toEqual([]);
});

/** Opens a playlist and removes a song. The answer waits for `release`. */
async function openWithUnsentEdit(page: Page) {
	const { api, errors } = await openLibrary(page);
	api.playlists.get('run')!.track_mbids = tracks.filter((track) => track.available).slice(0, 2).map(({ mbid }) => mbid);
	const { promise: answer, resolve: release } = Promise.withResolvers<void>();
	await page.route('**/v1/me/playlists/run/tracks/*', async (route) => {
		await answer;
		await route.fallback();
	});
	await page.getByTestId('library-sidebar').getByRole('link', { name: /^Morning run/ }).click();
	const songs = page.getByRole('list', { name: 'Morning run tracks' }).getByRole('listitem');
	await expect(songs).toHaveCount(2);
	await songs.first().getByRole('button', { name: /^More options for/ }).click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await expect(songs).toHaveCount(1);
	return { errors, release };
}

test('signing out does not ask about an edit without an answer', async ({ page }) => {
	const { errors } = await openWithUnsentEdit(page);
	const asked: string[] = [];
	page.on('dialog', (dialog) => { asked.push(dialog.type()); void dialog.accept(); });
	await page.route('**/v1/session/logout', (route) => route.fulfill({ json: { ok: true } }));
	await page.getByRole('button', { name: 'Account menu' }).click();
	await page.getByRole('menuitem', { name: 'Sign out' }).click();
	await page.waitForURL('**/login');
	expect(asked).toEqual([]);
	expect(errors).toEqual([]);
});

test('a search that was just typed still runs when the member stays', async ({ page }) => {
	const { errors, release } = await openWithUnsentEdit(page);
	const asked = page.waitForEvent('dialog', { timeout: 5_000 });
	await page.getByRole('searchbox', { name: 'Search' }).first().evaluate((box: HTMLInputElement) => {
		box.value = 'road';
		box.dispatchEvent(new Event('input', { bubbles: true }));
		setTimeout(() => location.reload());
	});
	await (await asked).dismiss();
	await page.waitForURL('**/search?q=road', { timeout: 5_000 });
	release();
	expect(errors).toEqual([]);
});

test('a playlist deleted after a stopped page load still opens the library', async ({ page }) => {
	const { release } = await openWithUnsentEdit(page);
	// After a release the files of this page are gone, so SvelteKit loads the whole next page instead.
	await page.route('**/_app/version.json', (route) => route.fulfill({ json: { version: 'next' } }));
	await page.route('**/_app/immutable/**', fail);
	const asked = page.waitForEvent('dialog', { timeout: 5_000 });
	await page.evaluate(() => {
		const link = Object.assign(document.createElement('a'), { href: '/requests' });
		document.body.append(link);
		link.click();
		link.remove();
	});
	const question = await asked;
	expect(question.type()).toBe('beforeunload');
	await question.dismiss();
	await page.unroute('**/_app/immutable/**', fail);
	release();
	await page.getByTestId('library-sidebar').getByRole('link', { name: /^Morning run/ }).click({ button: 'right' });
	await page.getByRole('menuitem', { name: 'Delete' }).click();
	await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
	await page.waitForURL('**/library', { timeout: 5_000 });
});

test('editing a playlist works by keyboard after the dialog fails to load', async ({ page }) => {
	const { api, errors } = await openLibrary(page);
	const row = page.getByTestId('library-sidebar').getByRole('link', { name: /^Morning run/ });
	const choose = async () => {
		// Escape hides a dialog before its close event removes it. A late event would close the next one.
		await expect(page.locator('dialog.nt-playlist-dialog')).toHaveCount(0);
		await page.keyboard.press('Shift+F10');
		await expect(page.getByRole('menuitem', { name: 'Edit details' })).toBeFocused();
		await page.keyboard.press('Enter');
	};
	const styles = '**/_app/immutable/assets/PlaylistDialogs.*.css';
	await page.route(styles, fail);
	await row.focus();
	await choose();
	await expect(failure(page)).toBeInViewport();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(row).toBeFocused();
	expect(writes(api)).toEqual([]);

	await page.unroute(styles, fail);
	await choose();
	const dialog = page.getByRole('dialog', { name: 'Edit details' });
	await expect(dialog).toHaveCount(1);
	await expect(failure(page)).toHaveCount(0);
	await expect(dialog.locator(':focus')).toHaveCount(1);
	await expect(dialog.getByLabel('Name')).toHaveValue('Morning run');
	await page.keyboard.press('Escape');
	await expect(dialog).toHaveCount(0);
	await expect(row).toBeFocused();
	expect(writes(api)).toEqual([]);

	await choose();
	await dialog.getByLabel('Name').fill('Evening run');
	// The row shows the new name before the save is sent.
	const saved = page.waitForResponse((response) =>
		response.request().method() === 'PATCH' && new URL(response.url()).pathname === '/v1/me/playlists/run', { timeout: 5_000 });
	await page.keyboard.press('Enter');
	const response = await saved;
	expect(response.ok()).toBe(true);
	expect(response.request().postDataJSON()).toEqual({ name: 'Evening run' });
	await response.finished();
	const renamed = page.getByTestId('library-sidebar').getByRole('link', { name: /^Evening run/ });
	await expect(renamed).toHaveCount(1);
	await expect(dialog).toHaveCount(0);
	await expect(renamed).toBeFocused();

	// Opening the dialog again gives a second save time to show up.
	await choose();
	await expect(dialog.getByLabel('Name')).toHaveValue('Evening run');
	await page.keyboard.press('Escape');
	await expect(dialog).toHaveCount(0);
	await expect(renamed).toBeFocused();
	expect(writes(api)).toEqual(['PATCH /v1/me/playlists/run']);
	expect(errors).toEqual([]);
});

test('renaming a folder after a failed edit load opens only the folder rename', async ({ page }) => {
	const { api, errors } = await openLibrary(page, {
		playlists: [{ id: 'run', name: 'Morning run' }],
		folders: [{ id: 'trips', name: 'Road trips' }]
	});
	const sidebar = page.getByTestId('library-sidebar');
	const runRow = sidebar.getByRole('link', { name: /^Morning run/ });
	const tripsRow = sidebar.getByRole('button', { name: /^Road trips/ });

	await page.route(dialogStyles, fail);
	await chooseRowAction(page, runRow, 'Edit details');
	await expect(failure(page)).toBeInViewport();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(runRow).toBeFocused();
	expect(writes(api)).toEqual([]);

	await page.unroute(dialogStyles, fail);
	await chooseRowAction(page, tripsRow, 'Rename');
	const dialog = page.getByRole('dialog', { name: 'Rename folder' });
	await expect(page.getByRole('dialog')).toHaveCount(1);
	await expect(dialog).toHaveCount(1);
	await expect(failure(page)).toHaveCount(0);
	await expect(dialog.getByLabel('Name')).toHaveValue('Road trips');
	await dialog.getByLabel('Name').fill('Weekend drives');
	const saved = page.waitForResponse((response) =>
		response.request().method() === 'PATCH' && new URL(response.url()).pathname === '/v1/me/playlist-folders/trips', { timeout: 5_000 });
	await page.keyboard.press('Enter');
	const response = await saved;
	expect(response.ok()).toBe(true);
	expect(response.request().postDataJSON()).toEqual({ name: 'Weekend drives' });
	await response.finished();
	await expect(dialog).toHaveCount(0);
	await expect(sidebar.getByRole('button', { name: /^Weekend drives/ })).toHaveCount(1);
	await expect(sidebar.getByRole('link', { name: /^Morning run/ })).toHaveCount(1);
	expect(writes(api)).toEqual(['PATCH /v1/me/playlist-folders/trips']);
	expect(errors).toEqual([]);
});

test('deleting another playlist after a failed rename load deletes only the selected playlist', async ({ page }) => {
	const { api, errors } = await openLibrary(page, {
		playlists: [{ id: 'run', name: 'Morning run' }, { id: 'night', name: 'Late night' }],
		folders: [{ id: 'trips', name: 'Road trips' }]
	});
	const sidebar = page.getByTestId('library-sidebar');
	const tripsRow = sidebar.getByRole('button', { name: /^Road trips/ });
	const nightRow = sidebar.getByRole('link', { name: /^Late night/ });

	await page.route(dialogStyles, fail);
	await chooseRowAction(page, tripsRow, 'Rename');
	await expect(failure(page)).toBeInViewport();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(tripsRow).toBeFocused();
	expect(writes(api)).toEqual([]);

	await page.unroute(dialogStyles, fail);
	await chooseRowAction(page, nightRow, 'Delete');
	const dialog = page.getByRole('dialog', { name: 'Delete “Late night”?' });
	await expect(page.getByRole('dialog')).toHaveCount(1);
	await expect(dialog).toHaveCount(1);
	await expect(failure(page)).toHaveCount(0);
	const deleted = page.waitForResponse((response) =>
		response.request().method() === 'DELETE' && new URL(response.url()).pathname === '/v1/me/playlists/night', { timeout: 5_000 });
	await dialog.getByRole('button', { name: 'Delete' }).click();
	const response = await deleted;
	expect(response.ok()).toBe(true);
	await response.finished();
	await expect(dialog).toHaveCount(0);
	await expect(sidebar.getByRole('link', { name: /^Late night/ })).toHaveCount(0);
	await expect(sidebar.getByRole('link', { name: /^Morning run/ })).toHaveCount(1);
	await expect(sidebar.getByRole('button', { name: /^Road trips/ })).toHaveCount(1);
	expect(writes(api)).toEqual(['DELETE /v1/me/playlists/night']);
	expect(errors).toEqual([]);
});

test('editing another playlist and deleting a folder work after failed delete loads', async ({ page }) => {
	const { api, errors } = await openLibrary(page, {
		playlists: [{ id: 'run', name: 'Morning run' }, { id: 'night', name: 'Late night' }],
		folders: [{ id: 'trips', name: 'Road trips' }]
	});
	const sidebar = page.getByTestId('library-sidebar');
	const runRow = sidebar.getByRole('link', { name: /^Morning run/ });
	const nightRow = sidebar.getByRole('link', { name: /^Late night/ });
	const tripsRow = sidebar.getByRole('button', { name: /^Road trips/ });

	await page.route(dialogStyles, fail);
	await chooseRowAction(page, runRow, 'Delete');
	await expect(failure(page)).toBeInViewport();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(runRow).toBeFocused();

	const secondFailure = page.waitForEvent('requestfailed', { predicate: (request) => request.url().includes('/PlaylistDialogs.'), timeout: 5_000 });
	await chooseRowAction(page, tripsRow, 'Delete');
	await secondFailure;
	await expect(failure(page)).toBeInViewport();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(tripsRow).toBeFocused();
	expect(writes(api)).toEqual([]);

	await page.unroute(dialogStyles, fail);
	await chooseRowAction(page, nightRow, 'Edit details');
	const editDialog = page.getByRole('dialog', { name: 'Edit details' });
	await expect(page.getByRole('dialog')).toHaveCount(1);
	await expect(editDialog).toHaveCount(1);
	await expect(failure(page)).toHaveCount(0);
	await expect(editDialog.getByLabel('Name')).toHaveValue('Late night');
	await editDialog.getByLabel('Name').fill('Midnight mix');
	const saved = page.waitForResponse((response) =>
		response.request().method() === 'PATCH' && new URL(response.url()).pathname === '/v1/me/playlists/night', { timeout: 5_000 });
	await page.keyboard.press('Enter');
	const saveResponse = await saved;
	expect(saveResponse.ok()).toBe(true);
	expect(saveResponse.request().postDataJSON()).toEqual({ name: 'Midnight mix' });
	await saveResponse.finished();
	await expect(editDialog).toHaveCount(0);
	await expect(sidebar.getByRole('link', { name: /^Morning run/ })).toHaveCount(1);
	await expect(sidebar.getByRole('link', { name: /^Midnight mix/ })).toHaveCount(1);

	await chooseRowAction(page, tripsRow, 'Delete');
	const deleteDialog = page.getByRole('dialog', { name: 'Delete “Road trips”?' });
	await expect(deleteDialog).toHaveCount(1);
	const deleted = page.waitForResponse((response) =>
		response.request().method() === 'DELETE' && new URL(response.url()).pathname === '/v1/me/playlist-folders/trips', { timeout: 5_000 });
	await deleteDialog.getByRole('button', { name: 'Delete' }).click();
	const deleteResponse = await deleted;
	expect(deleteResponse.ok()).toBe(true);
	await deleteResponse.finished();
	await expect(deleteDialog).toHaveCount(0);
	await expect(sidebar.getByRole('button', { name: /^Road trips/ })).toHaveCount(0);
	await expect(sidebar.getByRole('link', { name: /^Morning run/ })).toHaveCount(1);
	await expect(sidebar.getByRole('link', { name: /^Midnight mix/ })).toHaveCount(1);
	expect(writes(api)).toEqual(['PATCH /v1/me/playlists/night', 'DELETE /v1/me/playlist-folders/trips']);
	expect(errors).toEqual([]);
});

test('another selection during an in-flight load that fails does not strand folder creation or replay stale targets', async ({ page }) => {
	const { api, errors } = await openLibrary(page, {
		playlists: [{ id: 'run', name: 'Morning run' }, { id: 'night', name: 'Late night' }]
	});
	const sidebar = page.getByTestId('library-sidebar');
	const runRow = sidebar.getByRole('link', { name: /^Morning run/ });
	const nightRow = sidebar.getByRole('link', { name: /^Late night/ });

	const gate = await holdDialogStyles(page, fail);
	await chooseRowAction(page, runRow, 'Edit details');
	await gate.inflight;
	await expect(page.getByRole('dialog')).toHaveCount(0);

	await chooseRowAction(page, nightRow, 'Delete');
	await expect(sidebar).toHaveAttribute('data-fixture-dialog-request', 'delete:night');
	await gate.release();
	await expect(failure(page)).toBeInViewport();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	expect(writes(api)).toEqual([]);

	const create = await chooseCreateFolder(page);
	const dialog = page.getByRole('dialog', { name: 'Create folder' });
	await expect(page.getByRole('dialog')).toHaveCount(1);
	await expect(dialog).toHaveCount(1);
	await expect(failure(page)).toHaveCount(0);
	await dialog.getByLabel('Name').fill('Focus');
	const created = page.waitForResponse((response) =>
		response.request().method() === 'POST' && new URL(response.url()).pathname === '/v1/me/playlist-folders', { timeout: 5_000 });
	await page.keyboard.press('Enter');
	const response = await created;
	expect(response.ok()).toBe(true);
	expect(response.request().postDataJSON()).toEqual({ name: 'Focus' });
	await response.finished();
	await expect(dialog).toHaveCount(0);
	await expect(create).toBeFocused();
	await expect(sidebar.getByRole('button', { name: /^Focus/ })).toHaveCount(1);
	await expect(sidebar.getByRole('link', { name: /^Morning run/ })).toHaveCount(1);
	await expect(sidebar.getByRole('link', { name: /^Late night/ })).toHaveCount(1);
	expect(writes(api)).toEqual(['POST /v1/me/playlist-folders']);
	expect(errors).toEqual([]);
});

test('selecting another target while the dialog chunk loads opens only the newer target', async ({ page }) => {
	const { api, errors } = await openLibrary(page, {
		playlists: [{ id: 'run', name: 'Morning run' }, { id: 'night', name: 'Late night' }]
	});
	const sidebar = page.getByTestId('library-sidebar');
	const runRow = sidebar.getByRole('link', { name: /^Morning run/ });
	const nightRow = sidebar.getByRole('link', { name: /^Late night/ });

	const gate = await holdDialogStyles(page, (route) => route.continue());
	await chooseRowAction(page, runRow, 'Edit details');
	await gate.inflight;
	await expect(page.getByRole('dialog')).toHaveCount(0);

	await chooseRowAction(page, nightRow, 'Delete');
	await expect(sidebar).toHaveAttribute('data-fixture-dialog-request', 'delete:night');
	await gate.release();
	const dialog = page.getByRole('dialog', { name: 'Delete “Late night”?' });
	await expect(page.getByRole('dialog')).toHaveCount(1);
	await expect(dialog).toHaveCount(1);
	const deleted = page.waitForResponse((response) =>
		response.request().method() === 'DELETE' && new URL(response.url()).pathname === '/v1/me/playlists/night', { timeout: 5_000 });
	await dialog.getByRole('button', { name: 'Delete' }).click();
	const response = await deleted;
	expect(response.ok()).toBe(true);
	await response.finished();
	await expect(dialog).toHaveCount(0);
	await expect(sidebar.getByRole('link', { name: /^Morning run/ })).toHaveCount(1);
	await expect(sidebar.getByRole('link', { name: /^Late night/ })).toHaveCount(0);
	expect(writes(api)).toEqual(['DELETE /v1/me/playlists/night']);
	expect(errors).toEqual([]);
});

test('returning to the library after a failed delete load does not replay it and still creates a folder', async ({ page }) => {
	const { api, errors } = await openLibrary(page, {
		playlists: [{ id: 'run', name: 'Morning run' }]
	});
	const sidebar = page.getByTestId('library-sidebar');
	const runRow = sidebar.getByRole('link', { name: /^Morning run/ });

	await page.route(dialogStyles, fail);
	await chooseRowAction(page, runRow, 'Delete');
	await expect(failure(page)).toBeInViewport();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	expect(writes(api)).toEqual([]);

	await page.unroute(dialogStyles, fail);
	await page.getByRole('button', { name: 'Account menu' }).click();
	await page.getByRole('menuitem', { name: 'Account' }).click();
	await expect(page).toHaveURL(/\/account\/billing/);
	await page.getByRole('link', { name: 'Compare all plans' }).click();
	await expect(page).toHaveURL(/\/pricing/);
	await expect(sidebar).toHaveCount(0);

	await page.goBack();
	await page.goBack();
	await expect(page).toHaveURL(/\/library/);
	await expect(runRow).toBeVisible();
	await page.waitForLoadState('networkidle');
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(failure(page)).toHaveCount(0, { timeout: 1_000 });
	expect(writes(api)).toEqual([]);

	const create = await chooseCreateFolder(page);
	const dialog = page.getByRole('dialog', { name: 'Create folder' });
	await expect(page.getByRole('dialog')).toHaveCount(1);
	await expect(dialog).toHaveCount(1);
	await expect(failure(page)).toHaveCount(0);
	await dialog.getByLabel('Name').fill('Focus');
	const created = page.waitForResponse((response) =>
		response.request().method() === 'POST' && new URL(response.url()).pathname === '/v1/me/playlist-folders', { timeout: 5_000 });
	await page.keyboard.press('Enter');
	const response = await created;
	expect(response.ok()).toBe(true);
	expect(response.request().postDataJSON()).toEqual({ name: 'Focus' });
	await response.finished();
	await expect(dialog).toHaveCount(0);
	await expect(create).toBeFocused();
	await expect(sidebar.getByRole('button', { name: /^Focus/ })).toHaveCount(1);
	await expect(sidebar.getByRole('link', { name: /^Morning run/ })).toHaveCount(1);
	expect(writes(api)).toEqual(['POST /v1/me/playlist-folders']);
	expect(errors).toEqual([]);
});

test('a Search round trip dismisses only the playlist dialog load error', async ({ page }) => {
	const { errors } = await openLibrary(page);
	const sidebar = page.getByTestId('library-sidebar');
	const run = sidebar.getByRole('link', { name: /^Morning run/ });

	await page.route(dialogStyles, fail);
	await chooseRowAction(page, run, 'Edit details');
	await expect(failure(page)).toBeInViewport();

	await chooseRowAction(page, run, 'Duplicate');
	const duplicate = page.getByTestId('toast').filter({ hasText: 'Made Morning run (copy)' });
	await expect(duplicate).toBeVisible();
	await expect(failure(page)).toBeVisible();

	await page.locator('a[href="/search"]').first().click();
	await expect(page).toHaveURL(/\/search$/);
	await expect(sidebar).toBeVisible();
	await expect(failure(page)).toHaveCount(0);
	await expect(duplicate).toBeVisible();

	await sidebar.getByRole('link', { name: 'Your Library overview' }).click();
	await expect(page).toHaveURL(/\/library$/);
	await expect(failure(page)).toHaveCount(0);
	await expect(duplicate).toBeVisible();
	expect(errors).toEqual([]);
});

for (const rejectOn of ['Search', 'the second Library visit']) {
	test(`a held dialog load can fail on ${rejectOn} without showing a stale error`, async ({ page }) => {
		const { api, errors } = await openLibrary(page);
		const sidebar = page.getByTestId('library-sidebar');
		const run = sidebar.getByRole('link', { name: /^Morning run/ });
		const gate = await holdDialogStyles(page, fail);
		const preload = await page.evaluateHandle(() => {
			const result = { failed: false };
			window.addEventListener('vite:preloadError', () => { result.failed = true; }, { once: true });
			return result;
		});
		const returnToLibrary = async () => {
			await sidebar.getByRole('link', { name: 'Your Library overview' }).click();
			await expect(page).toHaveURL(/\/library$/);
		};

		await chooseRowAction(page, run, 'Edit details');
		await gate.inflight;
		await page.locator('a[href="/search"]').first().click();
		await expect(page).toHaveURL(/\/search$/);
		await expect(sidebar).toBeVisible();

		if (rejectOn !== 'Search') await returnToLibrary();
		await gate.release();
		await expect.poll(async () => (await preload.jsonValue()).failed).toBe(true);
		await expect(failure(page)).toHaveCount(0);
		await expect(page.getByRole('dialog')).toHaveCount(0);
		if (rejectOn === 'Search') await returnToLibrary();
		await expect(failure(page)).toHaveCount(0);

		await chooseCreateFolder(page);
		const dialog = page.getByRole('dialog', { name: 'Create folder' });
		await expect(dialog.getByLabel('Name')).toBeFocused();
		await page.keyboard.press('Escape');
		await expect(dialog).toHaveCount(0);
		await expect(failure(page)).toHaveCount(0);
		expect(writes(api)).toEqual([]);
		expect(errors).toEqual([]);
	});
}
