import { test, type Page } from '@playwright/test';
import { installApprovedDesignFixture, prepareApprovedDesignPlayback } from '../fixtures/approved-design.js';
import { visualBinding } from '../fixtures/signed-in-visual.js';

const dir = process.env['SHOT_DIR'];
test.skip(!dir, 'set SHOT_DIR to write the shell screenshots');

const viewports = {
	desktop: { viewport: { width: 1440, height: 900 }, hasTouch: false },
	phone: { viewport: { width: 390, height: 844 }, hasTouch: true }
};

async function visit(page: Page, path: string) {
	await page.evaluate((href) => {
		const link = document.createElement('a');
		link.href = href;
		document.body.append(link);
		link.click();
		link.remove();
	}, path);
	await page.waitForURL(`**${path}`);
}

for (const [name, context] of Object.entries(viewports)) {
	test.describe(name, () => {
	test.use({ ...context, colorScheme: 'dark', reducedMotion: 'reduce' });
	test(`shell screens at ${name}`, async ({ page }) => {
		await installApprovedDesignFixture(page);
		await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: visualBinding } }));
		await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
			eligible: true, quota: { limit: 5, used: 1, remaining: 4, resets_at: 1_893_456_000 },
			requests: [{ id: 'req1', kind: 'release', mbid: '00000000-0000-4000-8000-000000000001', title: 'Harbor Echoes',
				artist_name: 'North Quay', status: 'open', created_at: 1_790_000_000, resolved_at: null, supporters: 2 }],
			session_binding: visualBinding
		} }));
		await page.goto('/library');
		await page.getByTestId('library-list').waitFor();
		const primary = page.getByRole('navigation', { name: 'Primary', exact: true });
		await primary.getByRole('link', { name: 'Home', exact: true }).click();
		await primary.getByRole('link', { name: 'Your Library', exact: true }).click();
		await prepareApprovedDesignPlayback(page);
		const shoot = async (screen: string) => {
			await page.evaluate(() => document.fonts.ready);
			await page.waitForTimeout(400);
			await page.mouse.move(0, 0);
			await page.screenshot({ path: `${dir}/${screen}-${name}.png` });
		};
		await shoot('library');
		await visit(page, '/home');
		await shoot('home');
		await visit(page, '/search?q=night');
		await shoot('search');
		await visit(page, '/requests');
		await shoot('requests');
		await visit(page, '/now-playing');
		await shoot('now-playing');
	});
	});
}
