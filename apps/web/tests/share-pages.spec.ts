import { expect, test } from '@playwright/test';

const playlist = 'abcdefghijklmnopqrstuv';

test('a signed-out visitor gets a preview card for a shared link, and only the embed can be framed', async ({ page }) => {
	const landing = await page.goto(`/s/playlist/${playlist}`);
	await expect(page.getByRole('banner').getByRole('link', { name: 'Log in' })).toBeVisible();
	expect(landing?.status()).toBe(200);
	expect(landing?.headers()['x-frame-options']).toBe('DENY');
	await expect(page.locator('meta[property="og:site_name"]')).toHaveAttribute('content', 'NNTune');
	await expect(page.locator('meta[name="twitter:card"]')).toHaveAttribute('content', 'summary');
	await expect(page.getByRole('link', { name: 'Open in NNTune' })).toHaveAttribute('href', `/playlist/${playlist}`);
	await expect(page.getByRole('main').getByRole('link', { name: 'Sign in' })).toHaveAttribute('href', `/login?next=%2Fplaylist%2F${playlist}`);

	const embed = await page.goto(`/embed/playlist/${playlist}`);
	expect(embed?.headers()['x-frame-options']).toBeUndefined();
	expect(embed?.headers()['content-security-policy']).toContain('frame-ancestors *');
	await expect(page.getByRole('link', { name: 'Listen on NNTune' })).toHaveAttribute('target', '_blank');

	expect((await page.goto('/s/track/not-an-id'))?.status()).toBe(404);
	expect((await page.goto('/s/nope/abc'))?.status()).toBe(404);
});
