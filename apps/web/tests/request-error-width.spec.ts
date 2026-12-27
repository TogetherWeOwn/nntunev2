import { expect, test } from '@playwright/test';
import { artists } from './fixtures/catalogue-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

const reference = '0123456789abcdef';

// French has the longest display text of the four languages.
for (const locale of ['en', 'fr']) for (const width of [320, 390]) {
	test(`a failed song request fits a ${width} px phone in ${locale}`, async ({ page, context }) => {
		await context.grantPermissions(['clipboard-read', 'clipboard-write']);
		await page.setViewportSize({ width, height: 800 });
		await page.addInitScript((locale) => localStorage.setItem('nntune:preferences:v1', JSON.stringify({ locale })), locale);
		await installSearchMocks(page);
		await page.route('**/v1/track-requests', (route) => route.fulfill({
			status: 503, headers: { 'x-request-id': reference }, json: { code: 'unavailable', message: 'down', retryable: true }
		}));
		await page.goto(`/artist/${artists[0].mbid}`);
		const row = page.getByRole('list', { name: 'Popular tracks' }).getByRole('listitem').filter({ hasText: 'Glass Harbor' }).filter({ has: page.getByRole('button', { name: /^Request / }) });
		await row.getByRole('button', { name: /^Request / }).click();

		const alert = row.getByRole('alert');
		await expect(alert).toContainText('The request wasn’t sent. Try again.');
		await expect(alert).toContainText('Give us this code if you contact support.');
		await expect(alert).toContainText(reference);
		expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), 'pixels wider than the screen').toBeLessThanOrEqual(0);

		await alert.evaluate((node) => node.scrollIntoView({ block: 'center' }));
		const hidden = await alert.evaluate((node) => {
			const range = document.createRange();
			range.selectNodeContents(node);
			return [...range.getClientRects()].filter(({ left, right, top, width, height }) => width && height && (
				left < 0 || right > innerWidth || [left + 1, right - 1].some((x) => !node.contains(document.elementFromPoint(x, top + height / 2)))
			)).length;
		});
		expect(hidden, 'lines of the message that are cut off or covered').toBe(0);

		await alert.getByRole('button', { name: 'Copy code' }).click();
		await expect(alert).toContainText('Copied');
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(reference);
		expect(await row.getByText('Glass Harbor', { exact: true }).first().evaluate((title) => title.scrollWidth - title.clientWidth), 'pixels cut off the song title').toBe(0);
	});
}
