import { expect, test } from '@playwright/test';
import { artists, tracks } from './fixtures/catalogue-mocks.js';
import { installHomeMocks } from './fixtures/home-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

const reference = '0123456789abcdef';

// French has the longest display text of the four languages.
for (const locale of ['en', 'fr']) for (const width of [320, 390, 601, 760]) {
	const phone = width <= 390;
	test(`a failed song request fits a ${width} px ${phone ? 'phone' : 'table'} in ${locale}`, async ({ page, context }) => {
		await context.grantPermissions(['clipboard-read', 'clipboard-write']);
		await page.setViewportSize({ width: phone ? width : 1440, height: 800 });
		await page.addInitScript((locale) => localStorage.setItem('nntune:preferences:v1', JSON.stringify({ locale })), locale);
		await installSearchMocks(page);
		await page.route('**/v1/track-requests', (route) => route.fulfill({
			status: 503, headers: { 'x-request-id': reference }, json: { code: 'unavailable', message: 'down', retryable: true }
		}));
		await page.goto(`/artist/${artists[0].mbid}`);
		const table = page.getByRole('list', { name: 'Popular tracks' });
		if (!phone) {
			await table.evaluate((list, width) => list.closest<HTMLElement>('.wrap')!.style.width = width + 'px', width);
			expect(await table.evaluate((list) => list.clientWidth)).toBe(width);
		}
		const row = table.getByRole('listitem').filter({ hasText: 'Glass Harbor' }).filter({ has: page.getByRole('button', { name: /^Request / }) });
		await row.getByRole('button', { name: /^Request / }).click();

		const alert = row.getByRole('alert');
		await expect(alert).toContainText('The request wasn’t sent. Try again.');
		await expect(alert).toContainText('Give us this code if you contact support.');
		await expect(alert).toContainText(reference);
		expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), 'pixels wider than the screen').toBeLessThanOrEqual(0);

		await alert.evaluate((node) => node.scrollIntoView({ block: 'center' }));
		expect(await table.evaluate((list) => list.scrollWidth - list.clientWidth), 'pixels outside the table').toBe(0);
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

test('each failed mix request copies its own code while notifications are visible at 320 px', async ({ page, context }) => {
	await context.grantPermissions(['clipboard-read', 'clipboard-write']);
	await page.setViewportSize({ width: 320, height: 800 });
	await installHomeMocks(page);
	const mix = {
		id: 'daily-1', kind: 'daily', title: 'Daily Mix 1', subtitle: 'Aurora Signals and more',
		tracks: tracks.filter((track) => track.available).slice(0, 6),
		missing: tracks.filter((track) => !track.available).slice(0, 2)
	};
	await page.route('**/v1/me/mixes*', (route) => route.fulfill({
		json: { generated_for: '2026-12-09', week: '2026-W50', reason: null, mixes: [mix] }
	}));
	const codes = [reference, 'fedcba9876543210'];
	let request = codes.length;
	await page.route('**/v1/track-requests', (route) => route.fulfill({
		status: 503, headers: { 'x-request-id': codes[--request]! }, json: { code: 'unavailable', message: 'down', retryable: true }
	}));
	await page.goto('/made-for-you/daily-1');
	const list = page.getByRole('list', { name: 'Not on NNTune yet' });
	const rows = list.getByRole('listitem');
	await list.evaluate((node) => node.scrollIntoView({ block: 'end' }));
	for (const [i, code] of [...codes.entries()].reverse()) {
		await rows.nth(i).getByRole('button', { name: /^Request / }).click({ timeout: 2000 });
		await expect(rows.nth(i).getByRole('alert')).toContainText(code);
	}

	const notifications = page.getByTestId('toast');
	await expect(notifications).toHaveCount(2);
	await list.evaluate((node) => node.scrollIntoView({ block: 'center' }));
	for (const [i, code] of codes.entries()) {
		await expect(notifications.filter({ hasText: code })).toBeVisible();
		await rows.nth(i).getByRole('button', { name: 'Copy code' }).click({ timeout: 2000 });
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(code);
	}
	await notifications.filter({ hasText: reference }).getByRole('button', { name: 'Copy code' }).click();
	expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(reference);
	await expect(notifications).toHaveCount(2);
	expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
});

test('a mix save error is readable while a failed request notification is still present', async ({ page, context }) => {
	await context.grantPermissions(['clipboard-read', 'clipboard-write']);
	await page.setViewportSize({ width: 320, height: 568 });
	await installHomeMocks(page);
	const mix = {
		id: 'daily-1', kind: 'daily', title: 'Daily Mix 1',
		tracks: tracks.filter((track) => track.available).slice(0, 6),
		missing: tracks.filter((track) => !track.available).slice(0, 1)
	};
	await page.route('**/v1/me/mixes*', (route) => route.fulfill({
		json: { generated_for: '2026-12-09', mixes: [mix] }
	}));
	const failure = { code: 'unavailable', message: 'down', retryable: true };
	await page.route('**/v1/track-requests', (route) => route.fulfill({
		status: 503, json: { ...failure, request_id: reference }
	}));
	await page.goto('/made-for-you/daily-1');
	await page.getByRole('button', { name: /^Request / }).click();
	const request = page.getByTestId('toast').filter({ hasText: reference });
	await expect(request).toBeInViewport();

	await page.route('**/v1/me/playlists', (route) => route.fulfill({
		status: 503, json: { ...failure, request_id: 'fedcba9876543210' }
	}));
	await page.evaluate(() => scrollTo(0, 0));
	await page.getByRole('button', { name: 'Save to Your Library' }).click();
	await expect(page.getByText('We couldn’t make that playlist.')).toBeInViewport({ ratio: 1, timeout: 2000 });
	await request.getByRole('button', { name: 'Copy code' }).click({ timeout: 2000 });
	expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(reference);
});
