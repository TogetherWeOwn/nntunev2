import { expect, test } from '@playwright/test';
import {
	assertClean, assertNativeScheme, assertPalette, captureEvidence, choose, openAppearance,
	selected
} from './appearance.helpers';

test.afterEach(async ({ page }, testInfo) => captureEvidence(page, testInfo));

for (const saved of ['light', 'dark'] as const) {
	test(`APP-PAINT-01-${saved}: saved override is correct at the first revealed application frame under strict CSP`, async ({ page }, testInfo) => {
		const os = saved === 'light' ? 'dark' : 'light';
		const errors = await openAppearance(page, os, saved);
		await expect.poll(() => page.evaluate(() => (window as Window & { __appearanceAudit: { frames: string[] } }).__appearanceAudit.frames.length)).toBeGreaterThan(0);
		const frames = await page.evaluate(() => (window as Window & { __appearanceAudit: { frames: string[] } }).__appearanceAudit.frames);
		await testInfo.attach('first-revealed-frames', { body: JSON.stringify({ os, saved, frames }, null, 2), contentType: 'application/json' });
		await page.screenshot({ path: testInfo.outputPath(`appearance-first-frame-${saved}.png`) });
		expect(frames[0], 'must initialize the saved override before revealing themed content; do not relax CSP').toBe(saved === 'light' ? '#f7f8fb' : '#0b0d12');
		expect(new Set(frames)).toEqual(new Set([saved === 'light' ? '#f7f8fb' : '#0b0d12']));
		await assertPalette(page, saved);
		await assertClean(page, errors);
	});
}

test('APP-LIFE-01: System switches live; route navigation and repeated choices do not accumulate media listeners', async ({ page }) => {
	await page.addInitScript(() => {
		const media = window.matchMedia.bind(window);
		const active = new Map<MediaQueryList, Set<unknown>>();
		window.matchMedia = (query) => {
			const result = media(query);
			if (!query.includes('prefers-color-scheme')) return result;
			const listeners = new Set<unknown>();
			active.set(result, listeners);
			const add = result.addEventListener.bind(result);
			const remove = result.removeEventListener.bind(result);
			result.addEventListener = (type, listener, options) => {
				if (type === 'change' && listener) listeners.add(listener);
				add(type, listener, options);
			};
			result.removeEventListener = (type, listener, options) => {
				if (type === 'change') listeners.delete(listener);
				remove(type, listener, options);
			};
			const addLegacy = result.addListener.bind(result);
			const removeLegacy = result.removeListener.bind(result);
			result.addListener = (listener) => { if (listener) listeners.add(listener); addLegacy(listener); };
			result.removeListener = (listener) => { listeners.delete(listener); removeLegacy(listener); };
			const descriptor = Object.getOwnPropertyDescriptor(MediaQueryList.prototype, 'onchange');
			let onchange: unknown;
			Object.defineProperty(result, 'onchange', {
				configurable: true,
				get() { return descriptor?.get?.call(result); },
				set(listener) {
					listeners.delete(onchange);
					onchange = listener;
					if (listener) listeners.add(listener);
					descriptor?.set?.call(result, listener);
				}
			});
			return result;
		};
		(window as Window & { __appearanceListenerCount?: () => number }).__appearanceListenerCount = () =>
			[...active.values()].reduce((total, listeners) => total + listeners.size, 0);
	});
	const errors = await openAppearance(page, 'light');
	await selected(page, 'dark');
	await choose(page, 'system');
	await assertPalette(page, 'light');
	const count = () => page.evaluate(() => (window as Window & { __appearanceListenerCount: () => number }).__appearanceListenerCount());
	const initialCount = await count();
	const documentId = await page.evaluate(() => (window as Window & { __appearanceAudit: { documentId: string } }).__appearanceAudit.documentId);
	for (const os of ['dark', 'light', 'dark'] as const) {
		await page.emulateMedia({ colorScheme: os });
		await assertPalette(page, os);
		await assertNativeScheme(page, os);
	}
	// Login's real internal link starts client-side navigation. Subsequent
	// account links are deliberately not needed: no authenticated backend here.
	for (let i = 0; i < 3; i++) {
		await choose(page, 'light');
		await page.getByRole('link', { name: 'Create an account', exact: true }).click();
		await expect(page).toHaveURL(/\/signup$/);
		await selected(page, 'light');
		await assertPalette(page, 'light');
		await choose(page, 'system');
		await assertPalette(page, 'dark');
		await page.goBack();
		await expect(page).toHaveURL(/\/login$/);
		await selected(page, 'system');
		await assertPalette(page, 'dark');
		expect(await count(), 'listeners must return to the same System-mode baseline').toBe(initialCount);
	}
	expect(await page.evaluate(() => (window as Window & { __appearanceAudit: { documentId: string } }).__appearanceAudit.documentId), 'navigation must retain the document, not hide a leak behind a full reload').toBe(documentId);
	await assertClean(page, errors);
});

test('APP-REG-01: strict CSP and existing PWA metadata remain unchanged after selection and reload', async ({ page }) => {
	const errors = await openAppearance(page, 'light');
	await choose(page, 'dark');
	const response = await page.reload();
	expect(response).not.toBeNull();
	const csp = new Map(response!.headers()['content-security-policy'].split(';').map((directive) => {
		const [name, ...sources] = directive.trim().split(/\s+/);
		return [name, sources];
	}));
	expect(csp.get('script-src')).toContain("'self'");
	expect(csp.get('script-src')).not.toContain("'unsafe-inline'");
	expect(csp.get('script-src')).not.toContain("'unsafe-eval'");
	expect(csp.get('object-src')).toEqual(["'none'"]);
	expect(csp.get('frame-ancestors')).toEqual(["'none'"]);
	await expect(page.locator('link[rel="manifest"]')).toHaveCount(1);
	await expect(page.locator('link[rel="manifest"]')).toHaveAttribute('href', '/manifest.webmanifest');
	await expect(page.locator('meta[name="theme-color"]')).toHaveCount(1);
	await expect(page.locator('meta[name="theme-color"]')).toHaveAttribute('content', '#0b0d12');
	await assertClean(page, errors);
});
