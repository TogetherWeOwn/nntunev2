import { expect, test } from '@playwright/test';

test('a click waits until the page can handle it', async ({ page }) => {
	let release = () => {};
	const held = new Promise<void>((resolve) => { release = resolve; });
	await page.route('**/_app/immutable/**/*.js', async (route) => {
		await held;
		await route.continue();
	});
	await page.goto('/demo/player', { waitUntil: 'commit' });
	const next = page.getByTestId('player-next');
	await expect(next).toBeVisible();
	await expect(next.click({ timeout: 500 })).rejects.toThrow('intercepts pointer events');

	release();
	await next.click();
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
});
