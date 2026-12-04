import { expect, test } from '@playwright/test';

const pages = [
	{ name: 'login', path: '/login', heading: 'Sign in' },
	{ name: 'signup', path: '/signup', heading: 'Get started' },
	{ name: 'magic-link', path: '/auth/magic?token=visual-fixture', heading: 'Sign in' },
	{ name: 'magic-link-error', path: '/auth/magic', heading: 'Sign in' },
	{ name: 'not-found', path: '/auth/public-visual-not-found', heading: '404 — Page not found' }
] as const;

for (const colorScheme of ['light', 'dark'] as const) {
	for (const [size, viewport] of Object.entries({
		desktop: { width: 1280, height: 900 },
		mobile: { width: 375, height: 812 }
	})) {
		test.describe(`${size} ${colorScheme}`, () => {
			test.use({ viewport, colorScheme, isMobile: size === 'mobile', hasTouch: size === 'mobile' });

			for (const { name, path, heading } of pages) {
				test(`public visual snapshot — ${name}`, async ({ page }) => {
					if (name === 'not-found') {
						await page.setExtraHTTPHeaders({ 'cf-ray': '0123456789abcdef-SJC' });
					}

					const response = await page.goto(path);
					expect(response?.status()).toBe(name === 'not-found' ? 404 : 200);
					await expect(page.getByRole('heading', { name: heading, level: 1 })).toBeVisible();
					await expect(page.getByRole('navigation', { name: 'Public' })).toBeVisible();

					if (name === 'magic-link') {
						await expect(page.getByRole('button', { name: 'Sign in with this link' })).toBeVisible();
						await expect(page.getByRole('heading', { level: 1 })).toBeFocused();
					} else if (name === 'magic-link-error') {
						await expect(page.getByRole('alert')).toContainText("This sign-in link didn't work");
						await expect(page.getByRole('heading', { level: 1 })).toBeFocused();
					}

					expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(viewport.width);
					await expect(page).toHaveScreenshot(`${name}-${size}-${colorScheme}.png`, { fullPage: true });
				});
			}
		});
	}
}
