import { expect, test, type Page } from '@playwright/test';
import { openQueue, queueSong } from './helpers/library-page.js';

/** Song share links: what a row's "Copy link" writes, and what opening one does. */
const ITEMS = [
	{ id: 'share-coral', title: 'Coral Night', artist: 'Mira', streamUrl: '/test-audio/share-coral' },
	{ id: 'share-pine', title: 'Pine Morning', artist: 'North', streamUrl: '/test-audio/share-pine' }
];

type Fixture = Window & { __copied: string[]; __plays: number };

async function openSongs(page: Page, { url = '/library/tracks', refuseClipboard = false } = {}) {
	await page.route('**/api/library', (route) => route.fulfill({ json: ITEMS }));
	await page.route('**/test-audio/**', () => {});
	await page.addInitScript((refuse) => {
		const fixture = window as unknown as Fixture;
		fixture.__copied = [];
		fixture.__plays = 0;
		Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
			writeText: async (text: string) => {
				if (refuse) throw new DOMException('Denied', 'NotAllowedError');
				fixture.__copied.push(text);
			}
		} });
		HTMLMediaElement.prototype.play = function () {
			fixture.__plays += 1;
			return new Promise<void>(() => {});
		};
	}, refuseClipboard);
	await page.goto(url);
	await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
}

const row = (page: Page, id: string) => page.locator(`[data-testid="library-item"][data-id="${id}"]`);
const copied = (page: Page) => page.evaluate(() => (window as unknown as Fixture).__copied);
const plays = (page: Page) => page.evaluate(() => (window as unknown as Fixture).__plays);
const current = (page: Page) => page.locator('[data-testid="queue-item"][aria-current="true"]');
const audio = (page: Page) => page.getByTestId('audio-player');
const time = (page: Page) => audio(page).evaluate((node: HTMLAudioElement) => node.currentTime);

async function copyLink(page: Page, id: string) {
	await row(page, id).getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Copy link', exact: true }).click();
}

test('copy writes only the song and its live position, and changes nothing', async ({ page }) => {
	await openSongs(page, { url: '/library/tracks?token=SYNTHETIC_TOKEN#SYNTHETIC_FRAGMENT' });
	await queueSong(row(page, 'share-coral'));
	await audio(page).evaluate((node: HTMLAudioElement) => { node.currentTime = 95.9; });
	const origin = new URL(page.url()).origin;

	await copyLink(page, 'share-coral');
	await expect(page.getByTestId('toast').filter({ hasText: 'Link copied.' })).toBeVisible();
	await copyLink(page, 'share-pine');

	// A song that is not current is never stamped with another song's position.
	await expect.poll(() => copied(page)).toEqual([
		`${origin}/library/tracks?track=share-coral&t=95`,
		`${origin}/library/tracks?track=share-pine&t=0`
	]);
	await expect(page.getByTestId('queue-item')).toHaveCount(1);
	await expect(current(page)).toHaveAttribute('data-track-id', 'share-coral');
	expect(await time(page)).toBe(95.9);
	expect(await plays(page)).toBe(0);
});

test('a refused clipboard write never claims success', async ({ page }) => {
	await openSongs(page, { refuseClipboard: true });
	await copyLink(page, 'share-coral');
	await expect(page.getByTestId('toast')).toHaveText(/Could not copy the link\./);
	await expect(page.getByTestId('toast').filter({ hasText: 'Link copied.' })).toHaveCount(0);
});

test('an old /library link selects the song and seeks without playing it', async ({ page }) => {
	await openSongs(page, { url: '/library?track=share-pine&t=77' });
	await expect(page).toHaveURL(/\/library\/tracks\?track=share-pine&t=77$/);
	await expect(page.getByTestId('library-now-playing')).toContainText('Pine Morning');
	await expect(row(page, 'share-pine')).toHaveAttribute('data-highlighted', '');
	await expect.poll(() => time(page)).toBe(77);
	await expect(audio(page)).toHaveJSProperty('paused', true);
	expect(await plays(page)).toBe(0);
	await expect(page.getByTestId('library-share-invalid')).toHaveCount(0);
	await openQueue(page);
	await expect(page.getByTestId('queue-item')).toHaveCount(1);
});

test('invalid links say so and queue nothing', async ({ page }) => {
	for (const query of [
		'track=no-such-track&t=90', 't=90', 'track=share-coral&t=soon', 'track=share-coral', 'track=share-coral&t=-3'
	]) {
		await openSongs(page, { url: `/library/tracks?${query}` });
		await expect(page.getByRole('alert').and(page.getByTestId('library-share-invalid'))).toBeVisible();
		await expect(audio(page)).toHaveCount(0);
		await expect(page.getByTestId('library-now-playing')).toHaveCount(0);
		expect(await plays(page)).toBe(0);
	}
});
