import { expect, test } from '@playwright/test';
import { albums, artists } from './fixtures/catalogue-mocks.js';
import { installCatalogueMocks } from './fixtures/catalogue-mocks.js';

// A member opens these by URL on a cold load, with no earlier page to leave
// the player context behind. Each must render its own page, not the 500 shell.
const MEMBER_ROUTES = [
	`/album/${albums[0].mbid}`,
	`/artist/${artists[0].mbid}`,
	'/playlist/abc',
	'/queue',
	'/search',
	'/now-playing',
	'/library',
	'/library/tracks',
	'/library/liked',
	'/library/recent',
	'/home',
	'/requests',
	'/settings',
	'/account/billing'
];

for (const path of MEMBER_ROUTES) {
	test(`${path} cold-loads without a missing player context`, async ({ page }) => {
		const errors: string[] = [];
		page.on('pageerror', (error) => errors.push(error.message));
		await installCatalogueMocks(page);
		await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
		await page.goto(path);
		await expect(page.getByRole('main')).toBeVisible();
		await expect(page.getByRole('heading', { name: /Something went wrong/ })).toHaveCount(0);
		expect(errors.filter((message) => message.includes('missing_context'))).toEqual([]);
	});
}
