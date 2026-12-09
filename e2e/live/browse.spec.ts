import { mkdirSync, writeFileSync } from 'node:fs';
import { expect, liveSuite, test } from './fixtures.js';

const OUT = process.env.NNTUNE_LIVE_SHOTS ?? '/tmp/nnt/browse';
const VIEWPORTS = { desktop: { width: 1440, height: 900 }, foldable: { width: 840, height: 1000 }, phone: { width: 390, height: 844 } } as const;
const PAGES = [
	{ name: 'search', path: '/search', heading: /^search$/i },
	{ name: 'browse', path: '/browse', heading: /^browse$/i },
	{ name: 'charts', path: '/browse/charts', heading: /top charts/i },
	{ name: 'charts-songs', path: '/browse/charts/songs', heading: /top songs/i },
	{ name: 'charts-albums', path: '/browse/charts/albums', heading: /top albums/i },
	{ name: 'new-and-trending', path: '/browse/new-and-trending', heading: /new and trending/i }
] as const;

liveSuite('live browse', () => {
	for (const [vp, size] of Object.entries(VIEWPORTS)) {
		test(`browse pages at ${vp}`, async ({ page, journey }) => {
			mkdirSync(OUT, { recursive: true });
			await page.setViewportSize(size);
			const answers: Record<string, { status: number; items: number | null }> = {};
			const reads: Promise<void>[] = [];
			page.on('response', (response) => {
				const { pathname } = new URL(response.url());
				if (!pathname.startsWith('/v1/charts/')) return;
				reads.push(
					(async () => {
						const body = response.ok() ? await response.json().catch(() => null) : null;
						answers[pathname] = { status: response.status(), items: Array.isArray(body?.items) ? body.items.length : null };
						if (body && vp === 'desktop') writeFileSync(`${OUT}/api-${pathname.slice(1).replaceAll('/', '_')}.json`, JSON.stringify(body, null, 2));
					})()
				);
			});
			for (const { name, path, heading } of PAGES) {
				await journey.step(name, async () => {
					await page.goto(path);
					await expect(page.getByRole('heading', { name: heading }).first()).toBeVisible();
					await expect(page.getByRole('status')).toHaveCount(0, { timeout: 20_000 }).catch(() => {});
					await page.screenshot({ path: `${OUT}/${name}-${vp}.png` });
				});
			}
			await Promise.all(reads);
			await journey.attach('chart-answers', answers);
			for (const [path, answer] of Object.entries(answers)) expect(answer.status, path).toBe(200);
		});
	}

	test('the genre page is not offered while genres are off', async ({ page }) => {
		await page.goto('/browse');
		await expect(page.getByRole('link', { name: /^genres$/i })).toHaveCount(0);
		await expect(page.getByRole('link', { name: /^moods$/i })).toHaveCount(0);
	});
});
