import { expect, test } from '@playwright/test';
import { queueSong } from './helpers/library-page.js';

const rows = [
	{ id: 'recording-a', occurrence_key: 'job-a:1', title: 'Echo One', artist: 'First Artist' },
	{ id: 'recording-a', occurrence_key: 'job-a:2', title: 'Echo Two', artist: 'Second Artist' },
	{ id: 'recording-a', occurrence_key: 'job-b:1', title: 'Echo Three', artist: 'Third Artist' }
];

test('selecting the second occurrence queues its metadata with the recording id', async ({ page }) => {
	await page.route('**/api/library', (route) => route.fulfill({ json: rows }));
	await page.goto('/library/tracks');
	const second = page.getByTestId('library-item').filter({ hasText: 'Echo Two' });
	await second.getByRole('button', { name: 'Echo Two — Second Artist', exact: true }).click();
	const queued = page.getByTestId('queue-item');
	await expect(queued).toHaveCount(1);
	await expect(queued).toHaveAttribute('data-track-id', 'recording-a');
	await expect(queued).toContainText('Echo Two');
	await expect(queued).toContainText('Second Artist');
	await expect(queued).not.toContainText('First Artist');
	await expect(page.getByTestId('now-playing')).toContainText('Echo Two');

	// Recording-based queue/favorite identity is unchanged by occurrence selection.
	await queueSong(page.getByTestId('library-item').first());
	await expect(queued).toHaveCount(1);
	await expect(queued).toContainText('Second Artist');
	await second.getByRole('button', { name: 'Star Echo Two', exact: true }).click();
	await expect(page.getByTestId('library-item').getByRole('button', { name: /^Unstar/ })).toHaveCount(3);
});

test('the second occurrence copy link names the row but links the recording', async ({ page }) => {
	await page.addInitScript(() => {
		Object.defineProperty(navigator, 'clipboard', {
			configurable: true,
			value: { writeText: async (text: string) => sessionStorage.setItem('copied-occurrence-link', text) }
		});
	});
	await page.route('**/api/library', (route) => route.fulfill({ json: rows }));
	await page.goto('/library/tracks');
	await page.getByTestId('library-item').filter({ hasText: 'Echo Two' }).getByTestId('library-copy-link').click();
	await expect(page.getByTestId('library-share-status')).toHaveText('Copied link for Echo Two.');
	const copied = await page.evaluate(() => sessionStorage.getItem('copied-occurrence-link'));
	expect(new URL(copied!).searchParams.get('track')).toBe('recording-a');
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
});
