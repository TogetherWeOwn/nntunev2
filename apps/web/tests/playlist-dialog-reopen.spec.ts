import { expect, test, type Page } from '@playwright/test';
import { installApprovedDesignFixture } from './fixtures/approved-design.js';
import { installCatalogueMocks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';
import { visualBinding } from './fixtures/signed-in-visual.js';

type Probe = { closed: number; hold: boolean; held: EventTarget[] };
const probe = (page: Page) => page.evaluate(() => {
	const { closed, held } = (window as unknown as { probe: Probe }).probe;
	return { closed, held: held.length };
});
const writes = (api: PlaylistApi) => api.calls.filter((call) => !call.startsWith('GET '));
const rowNamed = (page: Page, name: string) => page.getByTestId('library-sidebar').getByRole('link', { name: new RegExp(`^${name}`) });

async function openLibrary(page: Page) {
	const errors: Error[] = [];
	page.on('pageerror', (error) => errors.push(error));
	await page.addInitScript(() => {
		const state: Probe = { closed: 0, hold: false, held: [] };
		Object.assign(window, { probe: state });
		window.addEventListener('close', (event) => {
			if (!state.hold || !event.isTrusted || !event.target) return;
			event.stopImmediatePropagation();
			state.held.push(event.target);
		}, true);
		const show = HTMLDialogElement.prototype.showModal;
		HTMLDialogElement.prototype.showModal = function () {
			// The app's own listener is already attached, so it has run by the time this one counts.
			this.addEventListener('close', () => { state.closed++; }, { once: true });
			show.call(this);
		};
	});
	await installCatalogueMocks(page);
	await installApprovedDesignFixture(page);
	const api = await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'run', name: 'Morning run' }] }));
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: visualBinding } }));
	await page.goto('/library');
	await expect(rowNamed(page, 'Morning run')).toBeVisible();
	await page.waitForLoadState('networkidle');
	return { api, errors };
}

for (const [action, title] of [['Edit details', 'Edit details'], ['Add to new folder', 'Create folder'], ['Delete', 'Delete “Morning run”?']] as const) {
	test(`${action} stays open when the last dialog's close event arrives late`, async ({ page }) => {
		const { api, errors } = await openLibrary(page);
		const row = rowNamed(page, 'Morning run');
		const dialog = page.getByRole('dialog', { name: title });
		const choose = async () => {
			await page.keyboard.press('Shift+F10');
			await page.getByRole('menuitem', { name: action }).press('Enter');
			await expect(dialog.locator(':focus')).toHaveCount(1);
		};
		await row.focus();
		await choose();
		await page.evaluate(() => { (window as unknown as { probe: Probe }).probe.hold = true; });
		await page.keyboard.press('Escape');
		await expect.poll(() => probe(page)).toEqual({ closed: 0, held: 1 });
		await expect(row).toBeFocused();

		await choose();
		await page.evaluate(() => {
			const { probe } = window as unknown as { probe: Probe };
			probe.hold = false;
			probe.held.pop()?.dispatchEvent(new Event('close'));
		});
		expect(await probe(page)).toEqual({ closed: 1, held: 0 });
		await expect(dialog).toHaveCount(1);
		await expect(dialog.locator(':focus')).toHaveCount(1);

		await page.keyboard.press('Escape');
		await expect(page.locator('dialog.nt-playlist-dialog')).toHaveCount(0);
		await expect(row).toBeFocused();
		expect(writes(api)).toEqual([]);
		expect(errors).toEqual([]);
	});
}

test('Edit details stays open when reopened by keyboard straight after Escape', async ({ page }) => {
	const { api, errors } = await openLibrary(page);
	const row = rowNamed(page, 'Morning run');
	const dialog = page.getByRole('dialog', { name: 'Edit details' });
	const name = dialog.getByLabel('Name');
	const focused = dialog.locator(':focus');
	const choose = async () => {
		await page.keyboard.press('Shift+F10');
		await page.keyboard.press('Enter');
	};
	await row.focus();
	await choose();
	await expect(focused).toHaveCount(1);
	for (let closed = 1; closed <= 10; closed++) {
		await page.keyboard.press('Escape');
		await choose();
		await expect.poll(() => probe(page)).toEqual({ closed, held: 0 });
		await expect(focused).toHaveCount(1);
	}

	await name.fill('Never saved');
	await page.keyboard.press('Escape');
	await expect(page.locator('dialog.nt-playlist-dialog')).toHaveCount(0);
	await expect(row).toBeFocused();
	expect(writes(api)).toEqual([]);

	await choose();
	await expect(name).toHaveValue('Morning run');
	await page.keyboard.press('Escape');
	await choose();
	await expect(focused).toHaveCount(1);
	await name.fill('Evening run');
	const saved = page.waitForResponse((response) => response.request().method() === 'PATCH', { timeout: 5_000 });
	await page.keyboard.press('Enter');
	const response = await saved;
	expect(response.request().postDataJSON()).toEqual({ name: 'Evening run' });
	await response.finished();
	const renamed = rowNamed(page, 'Evening run');
	await expect(renamed).toBeFocused();

	// Opening the dialog again gives a second save time to show up.
	await choose();
	await expect(name).toHaveValue('Evening run');
	await page.keyboard.press('Escape');
	await expect(page.locator('dialog.nt-playlist-dialog')).toHaveCount(0);
	await expect(renamed).toBeFocused();
	expect(writes(api)).toEqual(['PATCH /v1/me/playlists/run']);
	expect(errors).toEqual([]);
});

test('a dialog left open when leaving Library stays closed on return', async ({ page }) => {
	const { api, errors } = await openLibrary(page);
	const row = rowNamed(page, 'Morning run');
	const dialogs = page.locator('dialog.nt-playlist-dialog');
	const choose = async (action: string) => {
		await row.focus();
		await page.keyboard.press('Shift+F10');
		await expect(page.getByRole('menuitem', { name: 'Edit details' })).toBeFocused();
		await page.getByRole('menuitem', { name: action }).press('Enter');
	};
	const visit = (path: string) => page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		document.body.append(link);
		link.click();
		link.remove();
	}, path);
	await visit('/pricing');
	await expect(page.getByTestId('library-sidebar')).toHaveCount(0);
	await visit('/library');
	await expect(row).toBeVisible();
	await choose('Edit details');
	await expect(page.getByRole('dialog', { name: 'Edit details' })).toHaveCount(1);

	await page.goBack();
	await expect(page.getByTestId('library-sidebar')).toHaveCount(0);
	await expect(dialogs).toHaveCount(0);
	await page.goForward();
	await expect(row).toBeVisible();
	await page.waitForLoadState('networkidle');
	await expect(dialogs).toHaveCount(0);

	await choose('Delete');
	await expect(page.getByRole('dialog', { name: 'Delete “Morning run”?' })).toHaveCount(1);
	await expect(dialogs).toHaveCount(1);
	await page.keyboard.press('Escape');
	await expect(dialogs).toHaveCount(0);
	expect(writes(api)).toEqual([]);
	expect(errors).toEqual([]);
});

test('a dialog that loads after a missed account switch opens nothing', async ({ page }) => {
	const { api, errors } = await openLibrary(page);
	const row = rowNamed(page, 'Morning run');
	const dialogs = page.locator('dialog.nt-playlist-dialog');
	const styles = '**/_app/immutable/assets/PlaylistDialogs.*.css';
	const { promise: released, resolve: release } = Promise.withResolvers<void>();
	await page.route(styles, async (route) => {
		await released;
		await route.continue();
	});
	await row.focus();
	await page.keyboard.press('Shift+F10');
	const asked = page.waitForRequest(styles);
	const loaded = page.waitForResponse(styles);
	await page.getByRole('menuitem', { name: 'Edit details' }).press('Enter');
	await asked;
	// A page hears no storage event for its own write, so it misses this switch.
	await page.evaluate(() => localStorage.setItem('nntune.auth.generation.v1', crypto.randomUUID()));
	release();
	await (await loaded).finished();

	const edit = page.getByRole('menuitem', { name: 'Edit details' });
	await expect(async () => {
		await row.focus({ timeout: 1_000 });
		await page.keyboard.press('Shift+F10');
		await expect(edit).toBeFocused({ timeout: 1_000 });
	}).toPass({ timeout: 10_000 });
	await expect(dialogs).toHaveCount(0);
	await edit.press('Enter');
	await expect(page.getByRole('dialog', { name: 'Edit details' }).getByLabel('Name')).toHaveValue('Morning run');
	await page.keyboard.press('Escape');
	await expect(dialogs).toHaveCount(0);
	expect(writes(api)).toEqual([]);
	expect(errors).toEqual([]);
});
