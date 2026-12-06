import { expect, test, type Page } from '@playwright/test';

const viewportWidth = 390;

async function openPricing(page: Page) {
	await page.route('**/v1/plans', (route) =>
		route.fulfill({ status: 401, json: { code: 'unauthorized' } })
	);
	await page.goto('/pricing');
}

async function openPaywall(page: Page) {
	await page.route('**/v1/billing/checkout', (route) =>
		route.fulfill({ status: 402, json: { code: 'plan_limit_exceeded' } })
	);
	await openPricing(page);
	const opener = page.getByRole('button', { name: 'Choose Plus', exact: true });
	await expect(opener).toBeEnabled();
	await opener.press('Enter');
	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	await dialog.evaluate((el) => { el.scrollTop = 0; });
	await page.evaluate(() => window.scrollTo(0, 75));
	await expect.poll(() => page.evaluate(() => window.scrollY)).toBe(75);
	return { dialog, opener };
}

// Give the browser time to commit compositor scrolling after trusted input.
async function scrollPosition(page: Page) {
	return page.evaluate(async () => {
		await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
		return window.scrollY;
	});
}

test.describe('coarse-pointer paywall', () => {
	test.use({ viewport: { width: viewportWidth, height: 490 }, isMobile: true, hasTouch: true });

	test('paywall contains touch pans and the backdrop still dismisses', async ({ page, context }) => {
		const { dialog, opener } = await openPaywall(page);
		expect(await page.evaluate(() => matchMedia('(pointer: coarse)').matches)).toBe(true);
		const bounds = (await dialog.boundingBox())!;
		const y = bounds.y + bounds.height - 12;
		expect(bounds.x).toBeGreaterThan(4);
		const input = await context.newCDPSession(page);

		for (const x of [4, bounds.x + bounds.width / 2]) {
			await input.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
			for (const distance of [20, 40, 60, 80]) {
				await input.send('Input.dispatchTouchEvent', {
					type: 'touchMove', touchPoints: [{ x, y: y - distance }]
				});
			}
			await input.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
			expect(await scrollPosition(page)).toBe(75);
		}

		await page.touchscreen.tap(4, y);
		await expect(dialog).toBeHidden();
		await expect(opener).toBeFocused();
	});
});
