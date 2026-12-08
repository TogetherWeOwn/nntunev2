import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { installRequestMocks, myRequests } from '../fixtures/request-mocks.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/requests/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: { '#lib': `${webRoot}src/lib`, '$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts` } },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

const settle = (page: Page) => page.evaluate(async () => {
	await document.fonts.ready;
	await Promise.all([...document.images].map((img) => img.decode().catch(() => undefined)));
});
const search = async (page: Page) => {
	await page.getByRole('searchbox', { name: 'Search releases by title or artist' }).fill('harbor');
	await page.getByRole('button', { name: 'Search', exact: true }).click();
};

test('search, open a release and request a missing track', async ({ page, origin }) => {
	await installRequestMocks(page, { requests: myRequests });
	await page.goto(origin);
	await expect(page.getByRole('heading', { level: 1, name: 'Requests' })).toBeVisible();
	await search(page);
	await page.getByRole('button', { name: 'Glass Harbor' }).click();
	await expect(page.getByRole('heading', { level: 2, name: 'Glass Harbor' })).toBeFocused();
	await page.getByRole('button', { name: 'Request: Glass Tide' }).click();
	await expect(page.getByRole('status').filter({ hasText: 'Requested “Glass Tide”' })).toBeVisible();
	const list = page.getByRole('list', { name: 'Your track requests' });
	await expect(list.getByRole('listitem')).toHaveCount(6);
	await expect(list.getByRole('listitem').filter({ hasText: 'Velvet Static' }).getByRole('link', { name: 'Velvet Static' })).toHaveAttribute('href', '/library?album=Velvet+Static');
	await expect(list.getByRole('listitem').filter({ hasText: 'Glass Harbor' })).toContainText('Fetching');
	await expect(list.getByRole('button', { name: 'Retry Night Train to Bergen' })).toBeVisible();
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('a switched-off feature says so', async ({ page, origin }) => {
	await installRequestMocks(page, { off: true });
	await page.goto(origin);
	await expect(page.getByRole('alert')).toContainText('Track requests aren’t available right now.');
	await expect(page.getByRole('searchbox')).toHaveCount(0);
});

for (const [name, viewport, touch] of [['desktop', { width: 1440, height: 900 }, false], ['phone', { width: 390, height: 844 }, true]] as const) {
	test(`screenshot ${name}`, async ({ browser, origin }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, colorScheme: 'dark' });
		const page = await context.newPage();
		const shot = async (screen: string) => {
			await settle(page);
			await page.screenshot({ path: `${shotDir}/requests-${screen}-${name}.png`, fullPage: true });
		};
		await installRequestMocks(page);
		await page.goto(origin);
		await expect(page.getByText('You haven’t requested anything yet.')).toBeVisible();
		await shot('empty');
		await installRequestMocks(page, { requests: myRequests });
		await page.goto(origin);
		await search(page);
		await expect(page.getByRole('button', { name: 'Glass Harbor' })).toBeVisible();
		await shot('results');
		await page.getByRole('button', { name: 'Glass Harbor' }).click();
		await expect(page.getByRole('heading', { level: 2, name: 'Glass Harbor' })).toBeVisible();
		await shot('release');
		await page.getByRole('button', { name: 'Back to results' }).click();
		await page.getByRole('searchbox').fill('');
		await page.reload();
		await expect(page.getByRole('list', { name: 'Your track requests' })).toBeVisible();
		await shot('list');
		await installRequestMocks(page, { requests: myRequests, quota: { limit: 5, used: 5, remaining: 0, resets_at: Date.UTC(2026, 11, 31) / 1000 } });
		await page.reload();
		await expect(page.getByText('You\'ve used this month\'s requests', { exact: false })).toBeVisible();
		await shot('spent');
		await installRequestMocks(page, { eligible: false });
		await page.reload();
		await expect(page.getByText('needs a paid plan')).toBeVisible();
		await shot('plan');
		await installRequestMocks(page, { off: true });
		await page.reload();
		await expect(page.getByRole('alert')).toBeVisible();
		await shot('off');
		await context.close();
	});
}
