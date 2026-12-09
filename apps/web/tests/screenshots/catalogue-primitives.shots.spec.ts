import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Page } from '@playwright/test';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { mkdir } from 'node:fs/promises';
import { installCatalogueMocks } from '../fixtures/catalogue-mocks.js';
import { withIsolatedViteFixture } from '../vite-fixture.helpers.js';

const webRoot = decodeURIComponent(new URL('../../', import.meta.url).pathname);
const shotDir = process.env['SHOT_DIR'];
const test = base.extend<object, { origin: string }>({
	origin: [async ({}, use) => {
		await withIsolatedViteFixture({
			configFile: false,
			mode: 'browser-fixtures',
			root: `${webRoot}tests/fixtures/catalogue-primitives/`,
			publicDir: `${webRoot}static`,
			resolve: { alias: { '#lib': `${webRoot}src/lib`, '$app/env/public': `${webRoot}tests/fixtures/library-public-env.ts`, '$app/navigation': `${webRoot}tests/fixtures/playlist/navigation.ts` } },
			plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
			server: { host: '127.0.0.1', port: 0, fs: { allow: [webRoot] } }
		}, use);
	}, { scope: 'worker' }]
});

async function open(page: Page, origin: string) {
	await installCatalogueMocks(page);
	await page.goto(origin);
	await expect(page.getByRole('link', { name: 'Northern Drift' }).first()).toBeVisible();
	await page.evaluate(async () => {
		await document.fonts.ready;
		await Promise.all([...document.images].map((img) => img.decode().catch(() => undefined)));
	});
}

test('cards, shelves and track list behave as primitives', async ({ page, origin }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	await open(page, origin);
	const unavailable = page.locator('article', { hasText: 'Static Bloom' });
	await expect(unavailable.getByText('Not in catalogue')).toBeVisible();
	await expect(unavailable.getByRole('button', { name: 'Play Static Bloom' })).toHaveCount(0);
	await unavailable.hover();
	await expect(unavailable.getByRole('button', { name: 'Request Static Bloom' })).toBeVisible();
	await unavailable.getByRole('button', { name: 'Request Static Bloom' }).click();
	await expect(unavailable.getByRole('status')).toBeVisible();

	const list = page.getByRole('list', { name: 'Popular tracks' });
	await expect(list.getByRole('listitem')).toHaveCount(8);
	await expect(list.getByRole('listitem').nth(1)).toHaveAttribute('aria-current', 'true');
	await list.getByRole('button', { name: '1. Play Northern Drift' }).click();
	await expect(page.getByTestId('played')).toHaveText('Northern Drift');
	// The third track is not in the catalogue: a Request button replaces play and no play control exists.
	await expect(list.getByRole('listitem').nth(2).getByRole('button', { name: 'Request Glass Harbor' })).toBeVisible();
	await expect(list.getByRole('button', { name: '3. Play Glass Harbor' })).toHaveCount(0);
	const { violations } = await new AxeBuilder({ page }).analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
});

test('a failed request shows its error reference and can be retried', async ({ page, origin }) => {
	await open(page, origin);
	await page.route('**/v1/track-requests', (route) => route.fulfill({ status: 503, headers: { 'x-request-id': '0123456789abcdef' }, json: { code: 'unavailable', message: 'down', retryable: true } }));
	const button = page.getByRole('button', { name: 'Request Glass Harbor' });
	await button.click();
	await expect(page.getByRole('alert')).toContainText('The request wasn’t sent. Try again.');
	await expect(page.getByText('0123456789abcdef')).toBeVisible();
	await expect(button).toBeEnabled();
});

for (const [name, viewport, touch] of [['desktop', { width: 1440, height: 900 }, false], ['phone', { width: 390, height: 844 }, true]] as const) {
	test(`screenshot ${name}`, async ({ browser, origin }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, colorScheme: 'dark' });
		const page = await context.newPage();
		await open(page, origin);
		await page.screenshot({ path: `${shotDir}/catalogue-primitives-${name}.png`, fullPage: true });
		if (!touch) {
			const card = page.locator('article', { hasText: 'Glass Harbor' }).first();
			await card.hover();
			await expect(card.getByRole('button', { name: 'Play Glass Harbor' })).toHaveCSS('opacity', '1');
			await page.screenshot({ path: `${shotDir}/catalogue-card-play-hover-${name}.png`, clip: { x: 0, y: 0, width: 1440, height: 360 } });
			const missing = page.locator('article', { hasText: 'Static Bloom' });
			await missing.hover();
			await expect(missing.locator('.action')).toHaveCSS('opacity', '1');
			await page.screenshot({ path: `${shotDir}/catalogue-card-request-hover-${name}.png`, clip: { x: 0, y: 0, width: 1440, height: 360 } });
		}
		await context.close();
	});
}
