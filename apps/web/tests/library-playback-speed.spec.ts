import { expect, test, type Page } from '@playwright/test';
import { queueSong } from './helpers/library-page.js';
import { closePlaybackOptions, openPlaybackOptions } from './helpers/playback-options.js';

const tracks = [
	{ id: 'lib-coral', title: 'Coral Night', artist: 'Mira', streamUrl: '/test-audio/lib-coral' },
	{ id: 'lib-pine', title: 'Pine Morning', artist: 'North', streamUrl: '/test-audio/lib-pine' }
];
const audio = (page: Page) => page.getByTestId('audio-player').and(page.locator('audio'));
const speed = (page: Page) => page.getByRole('combobox', { name: 'Playback speed', exact: true });
const speedKey = 'nntune:playback-speed:v1';
const stored = (page: Page) => page.evaluate((key) => localStorage.getItem(key), speedKey);

async function openLibrary(page: Page) {
	await page.route('**/api/library', (route) => route.fulfill({ json: tracks }));
	await page.route('**/test-audio/**', () => {});
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(2);
}

async function enqueue(page: Page, index: number) {
	const track = tracks[index]!;
	await closePlaybackOptions(page);
	await queueSong(page.locator(`[data-testid="library-item"][data-id="${track.id}"]`));
}

test('speed follows the current decoder and restores across source change and reload', async ({ page }) => {
	await openLibrary(page);
	await expect(speed(page)).toHaveCount(0);
	await enqueue(page, 0);
	await openPlaybackOptions(page);
	await expect(speed(page)).toHaveValue('1');
	await expect(speed(page).locator('option')).toHaveText(['0.5x', '0.75x', '1x', '1.25x', '1.5x', '1.75x', '2x']);
	await openPlaybackOptions(page);
	await speed(page).selectOption('1.5');
	await expect(audio(page)).toHaveJSProperty('playbackRate', 1.5);
	await expect.poll(() => stored(page)).toBe('1.5');
	const old = (await audio(page).elementHandle())!;
	await old.evaluate((element) => { (element as HTMLAudioElement).playbackRate = 1.3; });
	await expect(speed(page)).toHaveValue('1.3');
	await expect.poll(() => stored(page)).toBe('1.3');
	await enqueue(page, 1);
	await openPlaybackOptions(page);
	await old.evaluate((element) => {
		(element as HTMLAudioElement).playbackRate = 0.25;
		document.querySelector<HTMLButtonElement>('button[aria-label="Next track"]')!.click(); // Before the queued ratechange.
	});
	await expect(page.getByTestId('now-playing')).toContainText('Pine Morning');
	await expect(audio(page)).toHaveAttribute('src', tracks[1]!.streamUrl);
	await expect(page.locator('audio')).toHaveCount(1);
	await expect(audio(page)).toHaveJSProperty('controls', true);
	await expect(audio(page)).toHaveJSProperty('playbackRate', 0.25);
	await old.evaluate((element) => {
		(element as HTMLAudioElement).playbackRate = 2;
		element.dispatchEvent(new Event('ratechange'));
	});
	await expect(speed(page)).toHaveValue('0.25');
	expect(await stored(page)).toBe('0.5');
	await page.reload();
	await enqueue(page, 0);
	await openPlaybackOptions(page);
	await expect(speed(page)).toHaveValue('0.5');
	await expect(audio(page)).toHaveJSProperty('playbackRate', 0.5);
});

test('Library and Demo speed labels each target their own select in a shared document', async ({ page }) => {
	await page.goto('/demo/player');
	const demo = page.getByTestId('playback-speed');
	const field = (testId: string) => page.getByTestId(testId).locator('..');
	const demoMarkup = await field('playback-speed').evaluate((node) => node.outerHTML);

	await openLibrary(page);
	await enqueue(page, 0);
	await openPlaybackOptions(page);
	const library = page.getByTestId('library-playback-speed');
	const libraryField = field('library-playback-speed');
	// The public Demo unmounts the Library player. Insert the actual rendered
	// Demo field before the live Library control to test native label association.
	await libraryField.evaluate((node, markup) => node.insertAdjacentHTML('beforebegin', markup), demoMarkup);

	await expect(demo).toHaveAccessibleName('Playback speed');
	await expect(library).toHaveAccessibleName('Playback speed');
	await openPlaybackOptions(page);
	await field('playback-speed').locator('label').click();
	await expect(demo).toBeFocused();
	await libraryField.locator('label').click();
	await expect(library).toBeFocused();
});
