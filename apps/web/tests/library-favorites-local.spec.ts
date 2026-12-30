import { expect, test, type BrowserContext, type Page } from '@playwright/test';
import { AUTH_GENERATION_KEY } from '../src/lib/auth-fence.js';
import { LIBRARY_AUTH_CONTEXT_KEY } from '../src/lib/library/cache.js';
import { albums, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';

test.describe('saves and playlists made before the library listing loads', () => {
	const binding = `${'a'.repeat(42)}A`;
	const SAVED_KEY = 'nntune.library.saved.v1.';
	const signInElsewhere = async (context: BrowserContext) => {
		const other = await context.newPage();
		await other.route('**/other-tab', (route) => route.fulfill({ contentType: 'text/html', body: '' }));
		await other.goto('/other-tab');
		await other.evaluate((key) => localStorage.setItem(key, 'someone-else'), AUTH_GENERATION_KEY);
	};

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

		api.calls.length = 0;
		await signInElsewhere(context);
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
		await signInElsewhere(context);
		await expect(page.getByText('Sign in to see this playlist.')).toBeVisible();
		await expect(page.getByTestId('toast')).toHaveCount(0, { timeout: 2_000 });
	});

	test('a song menu left open closes when another account signs in', async ({ page, context }) => {
		await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p0', name: 'Late night drive' }] }));
		await page.route('**/api/library', (route) => route.fulfill({ json: [{ id: tracks[0].mbid, title: tracks[0].title, artist: tracks[0].artist }], headers: { 'x-nntune-session-binding': binding } }));
		await page.goto('/library/tracks');
		await expect(page.locator('a.row[href="/playlist/p0"]')).toBeVisible();
		await page.getByTestId('track-more').first().click();
		await page.getByRole('menuitem', { name: /^Add to playlist/ }).click();
		await expect(page.getByRole('menuitem', { name: 'Late night drive' })).toBeVisible();
		await signInElsewhere(context);
		await expect(page.getByRole('menu')).toHaveCount(0);
	});

	test('Make private and Delete say access is gone only once the server has confirmed it', async ({ page }) => {
		await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p0', name: 'Late night drive', is_public: true }] }));
		const held: (() => void)[] = [];
		await page.route('**/v1/me/playlists/p0', async (route) => {
			if (route.request().method() !== 'GET') await new Promise<void>((resolve) => held.push(resolve));
			await route.fallback();
		});
		const confirm = async () => {
			await expect.poll(() => held.length).toBe(1);
			held.pop()!();
		};
		await page.goto('/playlist/p0');
		const main = page.getByRole('main');
		const choose = async (name: RegExp) => {
			await main.getByRole('button', { name: 'More options', exact: true }).click();
			await page.getByRole('menuitem', { name }).click();
		};
		await choose(/^Make private/);
		await expect(main.getByText('Making private…')).toBeVisible();
		await confirm();
		await expect(main.getByText('Private', { exact: true })).toBeVisible();

		await choose(/^Delete/);
		await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
		await expect(main.getByText('Deleting…')).toBeVisible();
		await confirm();
		await expect(page).toHaveURL(/\/library$/);
	});

	test('says neither Public nor Private after a Make public without an answer, also once reloaded, and can take it back', async ({ page }) => {
		const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p0', name: 'Late night drive' }] }));
		let land: (() => void) | undefined;
		await page.route('**/v1/me/playlists/p0', (route) => {
			if (route.request().method() !== 'PATCH' || land) return route.fallback();
			land = () => void (api.playlists.get('p0')!.is_public = true);
			return route.abort();
		});
		await page.goto('/playlist/p0');
		const main = page.getByRole('main'), rail = page.locator('a.row[href="/playlist/p0"]'), unsure = 'Visibility unknown';
		const choose = async (name: RegExp) => {
			await main.getByRole('button', { name: 'More options', exact: true }).click();
			await page.getByRole('menuitem', { name }).click();
		};
		await choose(/^Make public/);
		await expect(main.getByText(unsure)).toBeVisible();
		await page.reload();
		await expect(main.getByText(unsure)).toBeVisible();
		await expect(rail).toContainText(unsure);
		land!();
		await choose(/^Make private/);
		await expect(main.getByText('Private', { exact: true })).toBeVisible();
		expect(api.playlists.get('p0')!.is_public).toBe(false);
	});

	/** The data of a page the app opens, held back as on a slow connection. */
	const holdPage = async (page: Page, path: string) => {
		let release = () => {};
		const held = new Promise<void>((resolve) => (release = resolve));
		await page.route(`**${path}/__data.json*`, async (route) => {
			await held;
			await route.continue();
		});
		const asked = page.waitForRequest(`**${path}/__data.json*`);
		return { asked, release: () => {
			const arrived = page.waitForResponse(`**${path}/__data.json*`);
			release();
			return arrived;
		} };
	};
	const deleteFrom = async (page: Page, where: 'page' | 'rail') => {
		await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p0', name: 'Late night drive' }] }));
		let confirm = () => {};
		const confirmed = new Promise<void>((resolve) => (confirm = resolve));
		await page.route('**/v1/me/playlists/p0', async (route) => {
			if (route.request().method() === 'DELETE') await confirmed;
			await route.fallback();
		});
		await page.goto('/playlist/p0');
		await expect(page.getByRole('heading', { level: 1, name: 'Late night drive' })).toBeVisible();
		if (where === 'rail') await page.locator('a.row[href="/playlist/p0"]').click({ button: 'right' });
		else await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).click();
		await page.getByRole('menuitem', { name: 'Delete' }).click();
		await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
		await expect(page.getByRole('main').getByText('Deleting…')).toBeVisible();
		return confirm;
	};

	for (const kind of ['cancelled', 'modified']) test('Delete settles after a ' + kind + ' link click', async ({ page }) => {
		const confirm = await deleteFrom(page, 'page');
		const search = page.locator('a[href="/search"]').first();
		if (kind === 'cancelled') await page.evaluate(() => {
			document.body.addEventListener('click', (event) => event.preventDefault(), { once: true });
		});
		await search.click({ modifiers: kind === 'modified' ? ['Control'] : [] });
		await expect(page).toHaveURL(/\/playlist\/p0$/);
		confirm();
		await expect(page).toHaveURL(/\/library$/);
	});

	test('Delete in flight during an account switch cannot redirect', async ({ page, context }) => {
		const confirm = await deleteFrom(page, 'page');
		const opened: string[] = [];
		page.on('request', (request) => opened.push(new URL(request.url()).pathname));
		const settled = Promise.race([
			page.waitForEvent('requestfailed', (request) => request.method() === 'DELETE'),
			page.waitForEvent('requestfinished', (request) => request.method() === 'DELETE')
		]);
		await signInElsewhere(context);
		await expect(page.getByText('Sign in to see this playlist.')).toBeVisible();
		confirm();
		await settled;
		await expect(page).toHaveURL(/\/playlist\/p0$/);
		expect(opened).not.toContain('/library/__data.json');
		await page.getByRole('link', { name: 'Your Library' }).first().click();
		await expect(page).toHaveURL(/\/library$/);
	});

	test('Delete from the rail leaves the page of that playlist for the library', async ({ page }) => {
		(await deleteFrom(page, 'rail'))();
		await expect(page).toHaveURL(/\/library$/);
	});

	for (const beforePaint of [false, true]) test('Delete does not take over the link the member chose last' + (beforePaint ? ' when it finishes before the next paint' : ''), async ({ page }) => {
		if (beforePaint) await page.clock.install();
		const confirm = await deleteFrom(page, 'page'), search = await holdPage(page, '/search'), liked = await holdPage(page, '/library/liked');
		const opened: string[] = [];
		page.on('request', (request) => opened.push(new URL(request.url()).pathname));
		if (beforePaint) await page.clock.pauseAt(await page.evaluate(() => Date.now() + 1_000));
		await page.locator('a[href="/search"]').first().click();
		await search.asked;
		const deleted = page.waitForResponse((response) => response.request().method() === 'DELETE');
		confirm();
		await (await deleted).finished();
		await expect(page.locator('a.row[href="/playlist/p0"]')).toContainText('Deleting…');
		if (beforePaint) await page.clock.resume();
		await page.locator('a[href="/library/liked"]').first().click();
		await liked.asked;
		await liked.release();
		await expect(page).toHaveURL(/\/library\/liked$/);
		await expect(page.locator('a.row[href="/playlist/p0"]')).toHaveCount(0);
		await expect(page).toHaveURL(/\/library\/liked$/);
		expect(opened).not.toContain('/library/__data.json');
	});

	test('Delete does not move the next account to the library', async ({ page, context }) => {
		const confirm = await deleteFrom(page, 'page'), library = await holdPage(page, '/library');
		confirm();
		await library.asked;
		await signInElsewhere(context);
		await expect(page.getByText('Sign in to see this playlist.')).toBeVisible();
		await library.release();
		await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 250)));
		await expect(page).toHaveURL(/\/playlist\/p0$/);
		await page.getByRole('link', { name: 'Your Library' }).first().click();
		await expect(page).toHaveURL(/\/library$/);
	});

	test('signing out in another tab leaves no playlist of that account in the browser, also after a late answer', async ({ page, context }) => {
		const id = 'late-night-drive', api = new PlaylistApi({ playlists: [{ id, name: 'Late night drive' }] });
		await installPlaylistMocks(page, api);
		let answer = () => {};
		const late = new Promise<void>((resolve) => (answer = resolve));
		await page.route(`**/v1/me/playlists/${id}`, async (route) => {
			if (route.request().method() === 'PATCH') await late;
			await route.fallback();
		});
		// The song list gives the tab its own library storage, where the rail notes what was opened.
		await page.goto('/library/tracks');
		await page.evaluate(() => localStorage.setItem('unrelated', 'keep-me'));
		await expect.poll(() => page.evaluate((key) => sessionStorage.getItem(key), LIBRARY_AUTH_CONTEXT_KEY)).toBeTruthy();
		await page.locator(`a.row[href="/playlist/${id}"]`).click();
		await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).click();
		await page.getByRole('menuitem', { name: /^Make public/ }).click();
		const stored = () => page.evaluate((id) => Object.entries(localStorage).filter(([, value]) => value.includes(id)).map(([key]) => key.split('.v1')[0]).sort(), id);
		await expect.poll(stored).toEqual(['nntune.library.opened']);
		// The change has no answer yet, so a hash of the playlist stays. It does not tell which one.
		await expect.poll(() => page.evaluate(() => Object.keys(localStorage).filter((key) => key.startsWith('nntune.playlist.access.v1.')).length)).toBe(1);

		const other = await context.newPage();
		await installCatalogueMocks(other);
		await installPlaylistMocks(other, api);
		await other.route('**/v1/session/logout', (route) => route.fulfill({ json: {} }));
		await other.goto('/library');
		await other.getByRole('button', { name: 'Account menu' }).click();
		await other.getByRole('menuitem', { name: 'Sign out' }).click();
		await expect(other).toHaveURL(/\/login$/);
		expect(await stored()).toEqual([]);
		answer();
		await expect(page.getByText('Sign in to see this playlist.')).toBeVisible();
		await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 250)));
		expect(await stored()).toEqual([]);
		expect(await page.evaluate(() => localStorage.getItem('unrelated'))).toBe('keep-me');
	});

	test('a photo removed after a rename that failed stays removed', async ({ page }) => {
		const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p0', name: 'Late night drive', cover: true }, { id: 'p1', name: 'Road trip' }] }));
		await page.route('**/v1/me/playlists/p0', (route) => route.request().method() === 'PATCH' ? route.fulfill({ status: 503, json: {} }) : route.fallback());
		// An unfinished edit to another playlist delays the list that the failed rename asks for.
		let finish: (() => void) | undefined;
		await page.route('**/v1/me/playlists/p1', async (route) => {
			await new Promise<void>((resolve) => (finish = resolve));
			await route.fallback();
		});
		await page.goto('/library');
		const choose = async (id: string, name: RegExp) => {
			await page.locator(`a.row[href="/playlist/${id}"]`).click({ button: 'right' });
			await page.getByRole('menuitem', { name }).click();
		};
		await choose('p1', /^Make public/);
		await expect.poll(() => finish).toBeDefined();
		const dialog = page.getByRole('dialog');
		await choose('p0', /^Edit details/);
		await dialog.getByLabel('Name').fill('Night drive');
		await dialog.locator('input[type=file]').setInputFiles('tests/fixtures/approved-design/fern.webp');
		await dialog.getByRole('button', { name: 'Use photo' }).click();
		await dialog.getByRole('button', { name: 'Save' }).click();
		await choose('p0', /^Edit details/);
		await dialog.getByRole('button', { name: 'Remove photo' }).click();
		await dialog.getByRole('button', { name: 'Save' }).click();
		finish!();
		await expect.poll(() => api.calls.filter((call) => call.endsWith('/cover'))).toEqual(['PUT /v1/me/playlists/p0/cover', 'DELETE /v1/me/playlists/p0/cover']);
	});
});
