import { expect, type Locator, type Page } from '@playwright/test';

export const visualViewports = [
	{ name: 'desktop-light', width: 1200, height: 900, colorScheme: 'light' },
	{ name: 'mobile-dark', width: 375, height: 900, colorScheme: 'dark' }
] as const;

export const visualBinding = 'A'.repeat(43);
export const visualRelease = {
	mbid: '00000000-0000-4000-8000-000000000001',
	title: 'Harbor Echoes', artist_name: 'North Quay', year: 2025
};

/** Unhandled API calls get a response locally. No credentials or external data. */
export async function mockVisualApi(page: Page) {
	await page.route('**/*', (route) => {
		const { hostname, pathname } = new URL(route.request().url());
		if (!['localhost', '127.0.0.1'].includes(hostname)) return route.abort();
		if (pathname.startsWith('/v1/') || pathname === '/api/library') {
			return route.fulfill({ status: 404, json: {} });
		}
		return route.continue();
	});
	await page.route('**/v1/me/likes/session', (route) =>
		route.fulfill({ json: { session_binding: visualBinding } })
	);
}

export async function expectVisual(page: Page, target: Locator, name: string) {
	await expect(target).toBeVisible();
	await page.evaluate(() => document.fonts.ready);
	expect(await target.evaluate((element) => element.scrollWidth)).toBeLessThanOrEqual(
		await target.evaluate((element) => element.clientWidth)
	);
	await expect(target).toHaveScreenshot(name + '.png', {
		animations: 'disabled',
		scale: 'css'
	});
}
