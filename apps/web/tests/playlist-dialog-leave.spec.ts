import { expect, test, type Page, type Request, type Route } from '@playwright/test';
import { installApprovedDesignFixture } from './fixtures/approved-design.js';
import { installCatalogueMocks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';
import { visualBinding } from './fixtures/signed-in-visual.js';

// The import waits for its stylesheet, so holding that file holds the dialog.
const styles = '**/_app/immutable/assets/PlaylistDialogs.*.css';
const writes = (api: PlaylistApi) => api.calls.filter((call) => !call.startsWith('GET '));
const sidebar = (page: Page) => page.getByTestId('library-sidebar');
const row = (page: Page, name: string) => sidebar(page).getByRole('link', { name: new RegExp(`^${name}`) });

/** Asks for Create folder on Liked Songs, then follows Sign in to the login page while the dialog is still loading. */
async function leaveWhileLoading(page: Page) {
	const errors: Error[] = [];
	page.on('pageerror', (error) => errors.push(error));
	await page.addInitScript(() => {
		const show = HTMLDialogElement.prototype.showModal;
		const shown: string[] = [];
		HTMLDialogElement.prototype.showModal = function () {
			shown.push(this.querySelector('h1')?.textContent ?? '');
			show.call(this);
		};
		Object.assign(window, { shown });
	});
	await installCatalogueMocks(page);
	await installApprovedDesignFixture(page);
	const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'run', name: 'Morning run' }] }));
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: visualBinding } }));
	await page.goto('/library');
	await expect(row(page, 'Morning run')).toBeVisible();
	await page.route('**/api/library', (route) => route.fulfill({ status: 401, json: {} }));
	await row(page, 'Liked Songs').click();
	const signIn = page.getByRole('main').getByRole('link', { name: 'Sign in' });
	await expect(signIn).toBeVisible();
	await page.waitForLoadState('networkidle');
	// A handle belongs to one document, so reading it after a full reload throws.
	const shown = await page.evaluateHandle(() => (window as unknown as { shown: string[] }).shown);

	const held: Route[] = [];
	await page.route(styles, (route) => { held.push(route); });
	const scripts: string[] = [];
	const record = (request: Request) => { if (request.url().endsWith('.js')) scripts.push(request.url()); };
	page.on('request', record);
	await sidebar(page).getByRole('button', { name: 'Create', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Create a playlist folder' }).click();
	await expect.poll(() => held.length && scripts.length).toBeGreaterThan(0);
	page.off('request', record);
	expect(held).toHaveLength(1);
	await signIn.click();
	await expect(page).toHaveURL(/\/login$/);
	await expect(sidebar(page)).toHaveCount(0);

	const goBack = async () => {
		await page.goBack();
		await expect(page).toHaveURL(/\/library\/liked$/);
		await expect(row(page, 'Morning run')).toBeVisible();
	};
	const editOnce = async () => {
		expect(await shown.jsonValue()).toEqual([]);
		await expect(page.getByRole('dialog')).toHaveCount(0);
		await row(page, 'Morning run').focus();
		await page.keyboard.press('Shift+F10');
		await page.getByRole('menuitem', { name: 'Edit details' }).click();
		await page.getByRole('dialog', { name: 'Edit details' }).getByLabel('Name').fill('Evening run');
		const saved = page.waitForResponse((response) => response.request().method() === 'PATCH');
		await page.keyboard.press('Enter');
		await (await saved).finished();
		await expect(row(page, 'Evening run')).toHaveCount(1);
		await expect(page.getByRole('dialog')).toHaveCount(0);
		expect(await shown.jsonValue()).toEqual(['Edit details']);
		expect(writes(api)).toEqual(['PATCH /v1/me/playlists/run']);
		expect(errors).toEqual([]);
	};
	return { load: held[0], scripts, goBack, editOnce };
}

for (const loaded of ['after', 'before'] as const) {
	test(`a dialog left loading for the login page stays closed when it loads ${loaded} the return`, async ({ page }) => {
		const { load, scripts, goBack, editOnce } = await leaveWhileLoading(page);
		const release = async () => {
			await page.unroute(styles);
			await load.continue();
			expect(await (await load.request().response())?.finished()).toBeNull();
		};
		// Importing the same scripts joins the app's own import, so this returns after the app has handled the load.
		const settle = async () => {
			await page.waitForFunction((href) => [...document.styleSheets].some((sheet) => sheet.href === href), load.request().url());
			await page.evaluate(async (urls) => {
				const frame = () => new Promise((done) => requestAnimationFrame(() => setTimeout(done)));
				await frame();
				await Promise.all(urls.map((url) => import(url)));
				await frame();
			}, scripts);
		};
		if (loaded === 'before') {
			await release();
			await settle();
		}
		await goBack();
		if (loaded === 'after') await release();
		await settle();
		await editOnce();
	});
}

test('a dialog that fails to load on the login page is not asked for again on return', async ({ page }) => {
	const { load, goBack, editOnce } = await leaveWhileLoading(page);
	const url = load.request().url();
	await page.unroute(styles);
	const failed = page.waitForEvent('requestfailed', (request) => request === load.request());
	await load.abort();
	await failed;
	const asked: string[] = [];
	page.on('request', (request) => { if (request.url() === url) asked.push(request.resourceType()); });
	await goBack();
	// The page sends this after anything the returned sidebar asked for.
	await page.evaluate(async (href) => {
		await new Promise((done) => requestAnimationFrame(() => setTimeout(done)));
		await (await fetch(href)).text();
	}, url);
	expect(asked).toEqual(['fetch']);
	await editOnce();
});
