import { expect, test } from '@playwright/test';
import { nextButton } from './helpers/library-page.js';

for (const viewport of [{ width: 1280, height: 800 }, { width: 390, height: 844 }]) {
	test.describe(`${viewport.width}px web shell`, () => {
		test.use({ viewport });

		test('queue announcements stay unchanged on append and update on Next', async ({ page }, testInfo) => {
			await page.route('**/api/library', (route) =>
				route.fulfill({
					status: 200,
					contentType: 'application/json',
					body: JSON.stringify([
						{ id: 'mango', title: 'Mango Season', artist: 'Acceptance Band' },
						{ id: 'apple', title: 'Apple Cart', artist: 'Acceptance Band' }
					])
				})
			);
			await page.goto('/library/tracks');
			const nowPlaying = page.getByTestId('now-playing');
			await expect(nowPlaying).toContainText('Queue is empty');
			await expect(page.getByRole('list', { name: 'Playback queue' })).toBeAttached();
			await page.screenshot({ path: testInfo.outputPath('queue-empty.png'), fullPage: true });
			// Queue control only: the row also carries a star toggle button.
			const mangoButton = page.getByTestId('library-item').filter({ hasText: 'Mango Season' });
			await expect(mangoButton).toHaveAccessibleName('Mango Season — Acceptance Band');
			await expect(mangoButton).not.toHaveAttribute('aria-pressed');
			await mangoButton.click();
			await expect(mangoButton).toHaveAccessibleName('Mango Season — Acceptance Band — Queued');
			await expect(mangoButton).toHaveAttribute('aria-pressed', 'true');
			await mangoButton.click();
			await expect(page.getByTestId('queue-item')).toHaveCount(1);
			await expect(mangoButton).toHaveAccessibleName('Mango Season — Acceptance Band — Queued');
			await expect(nowPlaying).toContainText('Mango Season');
			await expect(page.getByRole('list', { name: 'Playback queue' })).toBeVisible();
			await nowPlaying.evaluate((element) => {
				const observed = element as HTMLElement & { mutations: MutationRecord[]; observer: MutationObserver };
				observed.mutations = [];
				observed.observer = new MutationObserver((records) => observed.mutations.push(...records));
				observed.observer.observe(element, { childList: true, characterData: true, subtree: true });
			});

			await page.getByRole('button', { name: 'Apple Cart — Acceptance Band' }).click();
			await expect(page.getByTestId('queue-item')).toHaveCount(2);
			expect(await nowPlaying.evaluate((element) => {
				const observed = element as HTMLElement & { mutations: MutationRecord[] };
				return observed.mutations.length;
			})).toBe(0);
			await page.screenshot({ path: testInfo.outputPath('queue-appended.png'), fullPage: true });

			await nextButton(page).click();
			await expect(nowPlaying).toContainText('Apple Cart');
			expect(await nowPlaying.evaluate((element) => {
				const observed = element as HTMLElement & { mutations: MutationRecord[]; observer: MutationObserver };
				observed.observer.disconnect();
				return observed.mutations.length;
			})).toBeGreaterThan(0);
			await expect(mangoButton).toHaveAccessibleName('Mango Season — Acceptance Band — Queued');
			await expect(mangoButton).toHaveAttribute('aria-pressed', 'true');
			await page.screenshot({ path: testInfo.outputPath('queue-advanced.png'), fullPage: true });
		});
	});
}
