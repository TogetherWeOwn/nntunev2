import { test, type Page } from '@playwright/test';
import { installApprovedDesignFixture, prepareApprovedDesignPlayback } from '../fixtures/approved-design.js';

const dir = process.env['SHOT_DIR'];
test.skip(!dir, 'set SHOT_DIR to write the mini player screenshots');

test.use({ viewport: { width: 390, height: 844 }, hasTouch: true, colorScheme: 'dark', reducedMotion: 'reduce' });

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

test('phone mini player and full-screen player', async ({ page }) => {
	await installApprovedDesignFixture(page);
	const shoot = async (screen: string) => {
		await page.evaluate(() => document.fonts.ready);
		await page.waitForTimeout(500);
		await page.mouse.move(0, 0);
		await page.screenshot({ path: `${dir}/${screen}-phone.png` });
	};
	await page.goto('/library');
	await page.getByTestId('library-list').waitFor();
	await shoot('mini-idle-library');
	await visit(page, '/home');
	await shoot('mini-idle-home');
	const primary = page.getByRole('navigation', { name: 'Primary', exact: true });
	await primary.getByRole('link', { name: 'Your Library', exact: true }).click();
	await prepareApprovedDesignPlayback(page);
	await shoot('mini-library');
	await visit(page, '/home');
	await shoot('mini-home');
	await page.getByTestId('mini-player').getByRole('link').click();
	await page.waitForURL('**/now-playing');
	await shoot('player-paused');
	await page.getByTestId('player-play-pause').first().click();
	await page.waitForFunction(() => !document.querySelector('audio')?.paused);
	await shoot('player-playing');
});
