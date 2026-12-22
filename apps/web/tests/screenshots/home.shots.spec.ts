import { expect, test, type Page } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { installHomeMocks } from '../fixtures/home-mocks.js';

const shotDir = process.env['SHOT_DIR'];
const views = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } } as const;
test.use({ colorScheme: 'dark' });

async function shoot(page: Page, name: string, view: keyof typeof views): Promise<void> {
	await page.evaluate(async () => {
		await document.fonts.ready;
		await Promise.all([...document.images].filter((img) => img.getClientRects().length).map((img) => img.decode().catch(() => undefined)));
	});
	await page.screenshot({ path: `${shotDir}/home-${name}-${view}.png` });
}

for (const [view, size] of Object.entries(views) as [keyof typeof views, { width: number; height: number }][]) {
	test.describe(view, () => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		test.use({ viewport: size });
		test.beforeAll(() => mkdir(shotDir!, { recursive: true }));

		test(`home with saved items and listening`, async ({ page }) => {
			await installHomeMocks(page);
			await page.goto('/home');
			await expect(page.getByRole('list', { name: 'Quick access' }).getByRole('link')).toHaveCount(8);
			await expect(page.getByRole('region', { name: 'Albums in your library' })).toBeVisible();
			await shoot(page, 'full', view);
		});

		test(`home for a new member`, async ({ page }) => {
			await installHomeMocks(page, { saved: false, plays: false });
			for (const path of ['**/api/library', '**/v1/releases', '**/v1/artists']) await page.route(path, (route) => route.fulfill({ json: [] }));
			await page.goto('/home');
			await expect(page.getByText('Your library is empty.')).toBeVisible();
			await shoot(page, 'empty', view);
		});
	});
}
