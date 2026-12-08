import { expect, test, type Page } from '@playwright/test';
import { libraryAudioUrl, mockLibraryAudio } from './helpers/library-test-audio.js';

const track = { id: 'keys-coral', title: 'Keys Coral', streamUrl: libraryAudioUrl('keys-coral') };
const audio = (page: Page) => page.getByTestId('audio-player');
const help = (page: Page) => page.getByTestId('shortcuts-button');
const status = (page: Page) => page.getByRole('region', { name: 'Player', exact: true }).getByRole('status');
const time = (page: Page) => audio(page).evaluate((node: HTMLAudioElement) => node.currentTime);
const keyPasses = (page: Page, key: string) => page.evaluate((key) => document.activeElement!.dispatchEvent(
	new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
), key);
async function openLibrary(page: Page) {
	await mockLibraryAudio(page);
	await page.route('**/api/library', (route) => route.fulfill({ json: [track] }));
	await page.goto(`/library/tracks?track=${track.id}&t=12`);
	await expect(page.locator('#library-density')).toBeAttached();
	await expect(status(page)).toHaveText('Paused');
	await expect(page.getByTestId('library-restart')).toBeEnabled();
	await expect.poll(() => time(page)).toBeCloseTo(12);
}

test('app shortcuts act once on the live native audio across routes and stop at teardown', async ({ page }) => {
	await openLibrary(page);
	const native = (await audio(page).elementHandle())!;
	await help(page).press('j');
	await expect.poll(() => time(page)).toBeCloseTo(2);
	await page.keyboard.press('k');
	await expect(status(page)).toHaveText('Playing');
	await page.keyboard.press('k');
	await expect(status(page)).toHaveText('Paused');
	const pausedAt = await time(page);
	const home = page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true });
	await home.click();
	await expect(page).toHaveURL(/\/home$/);
	await expect(page.locator('#library-density')).toHaveCount(0);
	await home.focus();
	await expect(home).toBeFocused();
	for (const key of ['0', '?', 'k', 'j', 'l']) expect(await keyPasses(page, key)).toBe(true);
	await home.evaluate((link) => link.addEventListener('keydown', () => {
		document.querySelector<HTMLButtonElement>('[data-testid="shortcuts-button"]')!.focus();
	}, { once: true }));
	expect(await keyPasses(page, '0')).toBe(true);
	await expect(help(page)).toBeFocused();
	const restartStatus = page.getByTestId('library-restart-status');
	expect(await time(page)).toBeCloseTo(pausedAt);
	await expect(restartStatus).toBeEmpty();
	const restart = page.getByTestId('library-restart');
	await restart.press('l');
	await expect.poll(() => time(page)).toBeCloseTo(pausedAt + 10);
	await page.keyboard.press('0');
	await expect.poll(() => time(page)).toBeCloseTo(0);
	await expect(restartStatus).toHaveText('Restarted Keys Coral.');
	expect(await native.evaluate((node: HTMLAudioElement) =>
		node === document.querySelector('audio') && node.controls && node.paused)).toBe(true);

	await restart.press('Shift+Slash');
	await expect(page.getByTestId('shortcuts-close')).toBeFocused();
	await audio(page).evaluate((node: HTMLAudioElement) => {
		node.currentTime = 7;
		Object.defineProperty(node, 'seekable', { value: { length: 0 } });
		node.dispatchEvent(new Event('progress'));
	});
	await expect(restart).toBeDisabled();
	await page.keyboard.press('Escape');
	await expect(help(page)).toBeFocused();
	expect(await keyPasses(page, '0')).toBe(true);
	expect(await time(page)).toBeCloseTo(7);
	await expect(restartStatus).toHaveText('Restarted Keys Coral.');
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
	await expect(help(page)).toHaveCount(0);
	expect(await page.evaluate(() => ['k', 'l', '0', '?'].every((key) => document.body.dispatchEvent(
		new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
	)))).toBe(true);
});
