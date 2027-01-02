import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { installApprovedDesignFixture, prepareApprovedDesignPlayback } from '../fixtures/approved-design.js';

const shotDir = process.env['SHOT_DIR'];
test.use({ viewport: { width: 1440, height: 900 } });
const views = { desktop: { width: 1440, height: 900 }, phone: { width: 390, height: 844 } } as const;

async function playAll(page: Page): Promise<void> {
	await installApprovedDesignFixture(page);
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-list')).toBeVisible();
	await prepareApprovedDesignPlayback(page);
	const navigation = page.getByRole('navigation', { name: 'Primary', exact: true });
	await navigation.getByRole('link', { name: 'Home', exact: true }).click();
	await expect(page.getByRole('heading', { level: 1, name: /^Good (morning|afternoon|evening)$/ })).toBeVisible();
}

async function shoot(page: Page, name: string): Promise<void> {
	await page.evaluate(async () => {
		await document.fonts.ready;
		await Promise.all([...document.images].filter((img) => img.getClientRects().length).map((img) => img.decode().catch(() => undefined)));
		if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
	});
	await page.mouse.move(0, 0);
	await page.screenshot({ path: `${shotDir}/queue-${name}.png` });
}

test('the bar queue button opens the queue beside any page', async ({ page }) => {
	await playAll(page);
	const queue = page.getByTestId('player-bar').getByRole('button', { name: 'Queue', exact: true });
	await expect(queue).toHaveAttribute('aria-pressed', 'false');
	await queue.click();
	await expect(queue).toHaveAttribute('aria-pressed', 'true');
	const panel = page.getByTestId('right-panel');
	await expect(panel.getByRole('heading', { name: 'Queue', exact: true })).toBeVisible();
	await expect(panel.getByTestId('queue-item')).toHaveCount(8);
	const { violations } = await new AxeBuilder({ page }).include('[data-testid="right-panel"]').analyze();
	expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual([]);
	await panel.getByTestId('queue-item').filter({ hasText: 'Velvet Static' }).hover();
	await panel.getByRole('button', { name: 'Remove Velvet Static from queue' }).click();
	await expect(panel.getByTestId('queue-item')).toHaveCount(7);
	const browseRequested = Promise.withResolvers<void>();
	const releaseBrowse = Promise.withResolvers<void>();
	await page.route('**/search/__data.json*', async (route) => {
		browseRequested.resolve();
		await releaseBrowse.promise;
		await route.continue();
	});
	try {
		await page.getByTestId('shell-topbar').getByRole('link', { name: 'Browse', exact: true }).press('Enter');
		await browseRequested.promise;
		await expect(panel.getByTestId('queue-item')).toHaveCount(7);
		await panel.getByRole('button', { name: 'Close queue panel' }).press('Enter');
		await expect(panel).toHaveCount(0);
		await expect(queue).toBeFocused();
	} finally {
		releaseBrowse.resolve();
	}
	await expect(page.getByRole('heading', { level: 1, name: 'Search', exact: true })).toBeVisible();
	await expect(queue).toBeFocused();
});

const panelClose = {
	'its close button': (page: Page) => page.getByRole('button', { name: 'Close queue panel' }).press('Enter'),
	Escape: (page: Page) => page.getByRole('button', { name: 'Close queue panel' }).press('Escape')
};

for (const [name, close] of Object.entries(panelClose)) {
	test(`closing the queue panel with ${name} never drops keyboard focus`, async ({ page }) => {
		await installApprovedDesignFixture(page);
		await page.goto('/library/tracks?view=tracks');
		await expect(page.getByTestId('library-list')).toBeVisible();
		await prepareApprovedDesignPlayback(page);
		const queue = page.getByTestId('player-bar').getByRole('button', { name: 'Queue', exact: true });
		const panel = page.getByTestId('right-panel');
		await queue.press('Enter');
		await close(page);
		await expect(panel).toHaveCount(0);
		await expect(queue).toBeFocused();
		await expect(page).toHaveURL(/\/library\/tracks\?view=tracks$/);

		await queue.press('Enter');
		await panel.getByRole('button', { name: 'Clear queue', exact: true }).click();
		await panel.getByRole('button', { name: 'Yes, clear queue' }).click();
		await expect(queue).toHaveCount(0);
		await close(page);
		await expect(panel).toHaveCount(0);
		await expect(page.getByRole('main')).toBeFocused();
	});
}

test('closing the queue panel on Now Playing keeps keyboard focus on the page', async ({ page }) => {
	await playAll(page);
	const bar = page.getByTestId('player-bar');
	await bar.getByRole('button', { name: 'Queue', exact: true }).click();
	await bar.getByRole('link', { name: 'Expand to Now Playing' }).click();
	await expect(page).toHaveURL(/\/now-playing$/);
	await page.getByRole('button', { name: 'Close queue panel' }).press('Enter');
	await expect(page.getByTestId('right-panel')).toHaveCount(0);
	await expect(page.getByRole('main')).toBeFocused();
});

for (const [name, viewport] of Object.entries(views)) {
	test(`screenshots ${name}`, async ({ browser }) => {
		test.skip(!shotDir, 'set SHOT_DIR to write screenshots');
		await mkdir(shotDir!, { recursive: true });
		const phone = name === 'phone';
		const context = await browser.newContext({ viewport, hasTouch: phone, isMobile: phone, colorScheme: 'dark', reducedMotion: 'reduce' });
		const page = await context.newPage();
		await playAll(page);
		const queue = page.getByTestId('player-bar').getByRole('button', { name: 'Queue', exact: true });
		await queue.click();
		if (phone) {
			await expect(page).toHaveURL(/\/queue$/);
			await expect(page.getByTestId('right-panel')).toHaveCount(0);
		}
		const body = phone ? page.getByRole('main') : page.getByTestId('right-panel');
		await expect(body.getByTestId('queue-item')).toHaveCount(8);
		await shoot(page, `open-${name}`);
		await body.getByRole('button', { name: 'Play Glass Harbor' }).click();
		await body.getByRole('button', { name: 'Recently played' }).click();
		await expect(body.getByRole('button', { name: 'Play Northern Drift' })).toBeVisible();
		await shoot(page, `recent-${name}`);
		await body.getByRole('button', { name: 'Queue', exact: true }).click();
		await body.getByRole('button', { name: 'Clear queue', exact: true }).click();
		await body.getByRole('button', { name: 'Yes, clear queue' }).click();
		await expect(body.getByRole('link', { name: 'Find music' })).toHaveAttribute('href', '/search');
		await shoot(page, `empty-${name}`);
		await context.close();
	});
}
