import { expect, test } from '@playwright/test';
import maintenance from '../../../ci/production-maintenance/release-worker.mjs';

const pages = [
	{ name: 'landing', path: '/', heading: 'NNTune' },
	{ name: 'login', path: '/login', heading: 'Sign in' },
	{ name: 'signup', path: '/signup', heading: 'Get started' },
	{ name: 'pricing', path: '/pricing', heading: 'Plans and pricing' },
	{ name: 'magic-link', path: '/auth/magic?token=visual-fixture', heading: 'Sign in' },
	{ name: 'magic-link-error', path: '/auth/magic', heading: 'Sign in' },
	{ name: 'not-found', path: '/auth/public-visual-not-found', heading: '404 — Page not found' },
	{ name: 'demo', path: '/demo/player', heading: 'Player resilience demo' },
	{ name: 'maintenance', path: '/public-maintenance-fixture', heading: 'NNTune is temporarily unavailable.' }
] as const;

// One baseline per viewport; each also covers one colour scheme.
const variants = [
	{ size: 'desktop', colorScheme: 'light', viewport: { width: 1280, height: 900 } },
	{ size: 'mobile', colorScheme: 'dark', viewport: { width: 375, height: 812 } }
] as const;

for (const { size, colorScheme, viewport } of variants) {
	test.describe(`${size} ${colorScheme}`, () => {
		test.use({ viewport, colorScheme, isMobile: size === 'mobile', hasTouch: size === 'mobile' });

		for (const { name, path, heading } of pages) {
			test(`public visual snapshot — ${name}`, async ({ page }) => {
				await page.addInitScript(() => matchMedia('(prefers-color-scheme: light)').matches && localStorage.setItem('nntune:appearance:v1', 'system'));
				if (name === 'maintenance') {
					await page.route(`**${path}`, async (route) => {
						const request = route.request();
						const response = maintenance.fetch(new Request(request.url(), { headers: request.headers() }));
						await route.fulfill({
							status: response.status,
							headers: Object.fromEntries(response.headers),
							body: await response.text()
						});
					});
				} else if (name === 'pricing') {
					await page.route('**/v1/plans', (route) =>
						route.fulfill({ status: 401, json: { code: 'unauthorized' } })
					);
				} else if (name === 'not-found') {
					await page.setExtraHTTPHeaders({ 'cf-ray': '0123456789abcdef-SJC' });
				}

				const response = await page.goto(path);
				expect(response?.status()).toBe(name === 'not-found' ? 404 : name === 'maintenance' ? 503 : 200);
				await expect(page.getByRole('heading', { name: heading, level: 1 })).toBeVisible();
				const nav = page.getByRole('navigation', { name: 'Public' });
				if (name === 'landing' || name === 'maintenance') await expect(nav).toHaveCount(0);
				else await expect(nav).toBeVisible();

				if (name === 'pricing') {
					await expect(page.getByRole('button', { name: 'Choose Plus', exact: true })).toBeEnabled();
				} else if (name === 'magic-link') {
					await expect(page.getByRole('button', { name: 'Sign in with this link' })).toBeVisible();
					await expect(page.getByRole('heading', { level: 1 })).toBeFocused();
				} else if (name === 'magic-link-error') {
					await expect(page.getByRole('alert')).toContainText("This sign-in link didn't work");
					await expect(page.getByRole('heading', { level: 1 })).toBeFocused();
				} else if (name === 'demo') {
					await expect(page.getByTestId('player-status')).toHaveText('Status: selected');
					await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
					const audio = page.getByTestId('demo-audio');
					await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => el.duration)).toBeGreaterThan(0);
					// Cached metadata can arrive before the Demo attaches its listener.
					await audio.dispatchEvent('durationchange');
					await expect(page.getByTestId('track-time-summary')).toHaveText('Elapsed 0:00 of 0:16');
					await expect(page.getByTestId('fallback-failure-artwork').getByTestId('track-artwork-fallback')).toBeVisible();
				}

				expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(viewport.width);
				await expect(page).toHaveScreenshot(`${name}-${size}-${colorScheme}.png`, { fullPage: true });
			});
		}
	});
}
