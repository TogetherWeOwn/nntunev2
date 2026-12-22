import { expect, test } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { installSearchMocks } from '../fixtures/search-mocks.js';

const shotDir = process.env['SHOT_DIR'];
const screens = [
	['empty', '/search', { recent: ['Fjord', 'Glass Harbor', 'Mira Vale'] }, 'Albums in your library'],
	['results-all', '/search?q=Fjord', {}, 'Top result'],
	['results-songs', '/search?q=Fjord&type=songs', {}, 'Static Bloom'],
	['results-albums', '/search?q=Aurora&type=albums', {}, 'Northern Drift'],
	['no-results', '/search?q=zzzz', {}, 'No results for']
] as const;
const sizes = [['desktop', { width: 1440, height: 900 }, false], ['foldable', { width: 945, height: 900 }, false], ['phone', { width: 390, height: 844 }, true]] as const;

for (const [size, viewport, touch] of sizes) {
	for (const [name, url, options, ready] of screens) {
		test(`search ${name} ${size}`, async ({ browser }) => {
			test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
			await mkdir(shotDir!, { recursive: true });
			const context = await browser.newContext({ viewport, hasTouch: touch, isMobile: touch, colorScheme: 'dark' });
			const page = await context.newPage();
			await installSearchMocks(page, options);
			await page.goto(url);
			await expect(page.getByRole('main').getByText(ready, { exact: false }).first()).toBeVisible();
			await page.evaluate(async () => {
				await document.fonts.ready;
				await Promise.all([...document.images].filter((img) => img.getClientRects().length).map((img) => img.decode().catch(() => undefined)));
			});
			await page.screenshot({ path: `${shotDir}/search-${name}-${size}.png`, fullPage: true });
			await context.close();
		});
	}
}
