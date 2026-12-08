import { expect, test } from '@playwright/test';
import { nextButton, queueSong } from './helpers/library-page.js';

// Phones reach the queue on its own page, so only the side panel announces beside the list.
test.use({ viewport: { width: 1280, height: 800 } });

test('queue announcements stay unchanged on append and update on Next', async ({ page }) => {
	await page.route('**/api/library', (route) => route.fulfill({ json: [
		{ id: 'mango', title: 'Mango Season', artist: 'Acceptance Band', streamUrl: '/test-audio/mango' },
		{ id: 'apple', title: 'Apple Cart', artist: 'Acceptance Band', streamUrl: '/test-audio/apple' }
	] }));
	await page.route('**/test-audio/**', () => {});
	await page.goto('/library/tracks');
	const song = (title: string) => page.getByTestId('library-item').filter({ hasText: title });
	await queueSong(song('Mango Season'));
	const nowPlaying = page.getByTestId('now-playing');
	await expect(nowPlaying).toContainText('Mango Season');
	await expect(page.getByRole('list', { name: 'Playback queue' })).toBeVisible();
	await nowPlaying.evaluate((element) => {
		const observed = element as HTMLElement & { mutations: MutationRecord[]; observer: MutationObserver };
		observed.mutations = [];
		observed.observer = new MutationObserver((records) => observed.mutations.push(...records));
		observed.observer.observe(element, { childList: true, characterData: true, subtree: true });
	});

	await queueSong(song('Apple Cart'));
	await expect(page.getByTestId('queue-item')).toHaveCount(2);
	expect(await nowPlaying.evaluate((element) =>
		(element as HTMLElement & { mutations: MutationRecord[] }).mutations.length)).toBe(0);

	await nextButton(page).click();
	await expect(nowPlaying).toContainText('Apple Cart');
	expect(await nowPlaying.evaluate((element) => {
		const observed = element as HTMLElement & { mutations: MutationRecord[]; observer: MutationObserver };
		observed.observer.disconnect();
		return observed.mutations.length;
	})).toBeGreaterThan(0);
});
