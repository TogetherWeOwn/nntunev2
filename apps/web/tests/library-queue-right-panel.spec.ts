import { expect, test, type Page } from '@playwright/test';
import { libraryAudioUrl, mockLibraryAudio } from './helpers/library-test-audio.js';

const tracks = [
	{ id: 'coral', title: `Coral ${'É'.repeat(60)}`, streamUrl: libraryAudioUrl('coral') },
	{ id: 'moss', title: 'Moss' },
	{ id: 'fern', title: 'Fern' }
];
const toggle = (page: Page) => page.getByRole('button', { name: 'Queue in side panel' });
const panel = (page: Page) => page.getByTestId('right-panel');
const next = (page: Page) => page.getByTestId('player-next');
const inline = (page: Page) => page.getByRole('main').getByTestId('player-next');
const queued = (page: Page) => page.getByTestId('queue-item');
const order = (page: Page) => queued(page).evaluateAll((rows) => rows.map((row) => row.getAttribute('data-track-id')));

async function seed(page: Page, pauseRefresh?: Promise<void>): Promise<void> {
	await mockLibraryAudio(page);
	let requests = 0;
	await page.route('**/api/library', async (route) => {
		if (requests++ > 0) await pauseRefresh;
		await route.fulfill({ json: tracks });
	});
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(tracks.length);
	for (const { id } of tracks) {
		await page.locator(`[data-testid="library-item"][data-id="${id}"]`).click();
	}
	await expect(queued(page)).toHaveCount(tracks.length);
}

async function keyboardOpen(page: Page): Promise<void> {
	await toggle(page).focus();
	await page.keyboard.press('Enter');
	await expect(panel(page).getByRole('button', { name: 'Close queue panel' })).toBeFocused();
	await expect(toggle(page)).toHaveAttribute('aria-expanded', 'true');
}

test('keyboard moves the same live queue to the right slot and back', async ({ page }) => {
	await seed(page);
	await expect(panel(page)).toHaveCount(0);
	await expect(inline(page)).toBeVisible();
	await page.getByRole('checkbox', { name: 'Select Fern for queue actions' }).check();
	const originalNext = (await next(page).elementHandle())!;
	const audio = page.getByTestId('audio-player');
	const originalAudio = (await audio.elementHandle())!;
	await keyboardOpen(page);
	await expect(inline(page)).toHaveCount(0);
	await expect(next(page)).toHaveCount(1);
	await expect(page.getByTestId('now-playing')).toHaveCount(1);
	expect(await originalNext.evaluate((node) => !!node.closest('[data-testid="right-panel"]'))).toBe(true);
	expect(await originalAudio.evaluate((node) => node.isConnected)).toBe(true);
	await expect(audio).toHaveCount(1);
	await expect(page.getByRole('checkbox', { name: 'Select Fern for queue actions' })).toBeChecked();
	expect(await order(page)).toEqual(['coral', 'moss', 'fern']);

	await page.keyboard.press('Tab');
	await expect(next(page)).toBeFocused();
	await page.keyboard.press('Enter');
	await expect(page.getByTestId('now-playing')).toContainText('Moss');
	await expect(panel(page).locator('[data-testid="queue-item"][aria-current="true"]')).toHaveAttribute('data-track-id', 'moss');
	expect(await order(page)).toEqual(['coral', 'moss', 'fern']);

	const filter = panel(page).getByRole('searchbox', { name: 'Filter queue' });
	await filter.fill('Fern');
	await page.keyboard.down('Escape');
	await expect(filter).toHaveValue('');
	await page.keyboard.down('Escape'); // Repeat while the key is still held.
	await page.keyboard.up('Escape');
	await expect(filter).toBeFocused();
	await page.keyboard.press('Escape');
	await expect(toggle(page)).toBeFocused();
	await expect(toggle(page)).toHaveAttribute('aria-expanded', 'false');
	await expect(panel(page)).toHaveCount(0);
	await expect(inline(page)).toBeVisible();
	expect(await originalNext.evaluate((node) => !!node.closest('main'))).toBe(true);
	await expect(page.getByRole('checkbox', { name: 'Select Fern for queue actions' })).toBeChecked();

	await keyboardOpen(page);
	await page.keyboard.press('Space');
	await expect(toggle(page)).toBeFocused();
	await expect(panel(page)).toHaveCount(0);
});

for (const view of ['Tracks', 'Albums', 'outside the panel'] as const) {
	test(`auth teardown restores or preserves focus: ${view}`, async ({ page }) => {
		await seed(page);
		const home = page.getByTestId('shell-topbar').getByRole('link', { name: 'Home' });
		const retry = page.getByRole('button', { name: 'Retry', exact: true });
		const collections = page.getByRole('region', { name: 'Library collections' });
		if (view === 'Albums') {
			await page.route('**/v1/releases', (route) => route.fulfill({ json: [] }));
			await page.getByRole('button', { name: 'Albums', exact: true }).click();
			await expect(collections.getByRole('status')).toHaveText('No albums in the loaded results.');
		}
		await keyboardOpen(page);
		if (view === 'outside the panel') await home.focus();
		const otherTab = await page.context().newPage();
		await otherTab.goto('/login');
		await otherTab.evaluate(() => window.localStorage.setItem('nntune.library.auth-transition.v1', 'fixture'));
		await otherTab.close();
		await expect(panel(page)).toHaveCount(0);
		await expect(queued(page)).toHaveCount(0);
		const recovery = view === 'Albums' ? collections.getByRole('link', { name: 'Sign in' }) : view === 'Tracks' ? retry : home;
		await expect(recovery).toBeFocused();
		if (view !== 'Tracks') return;
		await expect(page.getByRole('alert')).toContainText(/session changed/i);
		await retry.click();
		await keyboardOpen(page);
		await home.click();
		await expect(page).toHaveURL(/\/home$/);
		// The open queue follows the member: the shell panel replaces Library's own.
		await expect(panel(page).getByRole('heading', { name: 'Queue', exact: true })).toBeVisible();
		await expect(next(page)).toHaveCount(0);
	});
}
