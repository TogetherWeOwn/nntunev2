import { expect, test, type Page } from '@playwright/test';
import { libraryAudioUrl, mockLibraryAudio } from './helpers/library-test-audio.js';
import { openPlaybackOptions } from './helpers/playback-options.js';

const track = { id: 'keys-coral', title: 'Keys Coral', streamUrl: libraryAudioUrl('keys-coral') };
const audio = (page: Page) => page.getByTestId('audio-player');
const options = (page: Page) => page.getByRole('button', { name: 'Playback options', exact: true });
const search = (page: Page) => page.locator('.nt-topbar-search input');
const status = (page: Page) => page.getByRole('region', { name: 'Player', exact: true }).getByRole('status');
const time = (page: Page) => audio(page).evaluate((node: HTMLAudioElement) => node.currentTime);
const keyPasses = (page: Page, key: string) => page.evaluate((key) => document.activeElement!.dispatchEvent(
	new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
), key);
async function openLibrary(page: Page) {
	await mockLibraryAudio(page);
	await page.route('**/api/library', (route) => route.fulfill({ json: [track] }));
	await page.goto(`/library/tracks?track=${track.id}&t=12`);
	await expect(page.getByTestId('library-list')).toBeAttached();
	await expect(status(page)).toHaveText('Paused');
	await expect(page.getByTestId('library-restart')).toBeEnabled();
	await expect.poll(() => time(page)).toBeCloseTo(12);
}

test('app shortcuts act once on the live native audio from any focus, across routes, and stop at teardown', async ({ page }) => {
	await openLibrary(page);
	const native = (await audio(page).elementHandle())!;
	await page.keyboard.press('j');
	await expect.poll(() => time(page)).toBeCloseTo(2);
	await page.keyboard.press('k');
	await expect(status(page)).toHaveText('Playing');
	await page.keyboard.press('Space');
	await expect(status(page)).toHaveText('Paused');
	await page.keyboard.press('Space');
	await expect(status(page)).toHaveText('Playing');
	await page.keyboard.press('k');
	await expect(status(page)).toHaveText('Paused');
	const home = page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true });
	await home.click();
	await expect(page).toHaveURL(/\/home$/);
	await expect(page.getByTestId('library-list')).toHaveCount(0);
	await home.focus();
	await expect(home).toBeFocused();
	expect(await keyPasses(page, 'j')).toBe(false);
	await expect.poll(() => time(page)).toBeCloseTo(0);
	const restartStatus = page.getByTestId('library-restart-status');
	const restart = page.getByTestId('library-restart');
	await restart.focus();
	await page.keyboard.press('l');
	await expect.poll(() => time(page)).toBeGreaterThan(0);
	await page.keyboard.press('0');
	await expect.poll(() => time(page)).toBeCloseTo(0);
	await expect(restartStatus).toHaveText('Restarted Keys Coral.');
	expect(await native.evaluate((node: HTMLAudioElement) =>
		node === document.querySelector('audio') && node.controls && node.paused)).toBe(true);

	// A focused button keeps its own Space: it presses Restart once at the start and does not toggle play.
	await restart.focus();
	await page.keyboard.press('Space');
	await expect(restartStatus).toHaveText('Already at the start of Keys Coral.');
	await expect(status(page)).toHaveText('Paused');

	// Typing in search never reaches the player.
	await page.keyboard.press('/');
	await expect(search(page)).toBeFocused();
	await page.keyboard.type('kjl ');
	await expect(search(page)).toHaveValue('kjl ');
	await expect(status(page)).toHaveText('Paused');
	await search(page).blur();

	await page.keyboard.press('Shift+Slash');
	await expect(page.getByTestId('shortcuts-close')).toBeFocused();
	const dialog = page.getByTestId('shortcuts-dialog');
	await expect(dialog.getByRole('heading', { name: /^(Playback|Queue|Navigation)$/ })).toHaveCount(3);
	await page.keyboard.press('k');
	await expect(status(page)).toHaveText('Paused');
	await page.keyboard.press('Escape');
	await expect(dialog).toHaveCount(0);

	// The same dialog opens from the Playback options menu and gives focus back to it.
	await openPlaybackOptions(page);
	await page.getByRole('button', { name: 'Keyboard shortcuts', exact: true }).click();
	await expect(dialog).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(dialog).toHaveCount(0);
	await expect(options(page)).toBeFocused();

	await audio(page).evaluate((node: HTMLAudioElement) => {
		node.currentTime = 7;
		Object.defineProperty(node, 'seekable', { value: { length: 0 } });
		node.dispatchEvent(new Event('progress'));
	});
	await expect(restart).toBeDisabled();
	await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
	expect(await keyPasses(page, '0')).toBe(true);
	expect(await time(page)).toBeCloseTo(7);
	await expect(restartStatus).toHaveText('Already at the start of Keys Coral.');
	// A delegated link leaves the app shell without replacing the JS realm.
	await page.evaluate(() => {
		const exit = document.createElement('a');
		exit.href = '/pricing';
		exit.textContent = 'Leave shortcut fixture';
		document.body.append(exit);
	});
	await page.getByRole('link', { name: 'Leave shortcut fixture' }).click();
	await expect(page).toHaveURL(/\/pricing$/);
	await expect(page.getByRole('link', { name: 'Leave shortcut fixture' })).toBeAttached();
	await expect(audio(page)).toHaveCount(0);
	await expect(options(page)).toHaveCount(0);
	expect(await page.evaluate(() => ['k', 'l', '0', '?'].every((key) => document.body.dispatchEvent(
		new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
	)))).toBe(true);
});
