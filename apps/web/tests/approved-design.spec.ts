import { expect, test } from '@playwright/test';
import {
	approvedDesignScenarios,
	approvedDesignScreenshot,
	installApprovedDesignFixture,
	prepareApprovedDesignPlayback
} from './fixtures/approved-design.js';

for (const { title, suffix, context } of approvedDesignScenarios) {
	test.describe(title, () => {
		test.use(context);
		test('renders all four approved listening surfaces', async ({ page }) => {
			await page.clock.setFixedTime(new Date('2026-01-01T20:00:00Z'));
			await installApprovedDesignFixture(page);
			await page.goto('/library/tracks');
			await expect(page.getByTestId('library-list')).toBeVisible();
			const navigation = page.getByRole('navigation', { name: 'Primary', exact: true });
			await Promise.all([page.waitForURL('/home'), navigation.getByRole('link', { name: 'Home', exact: true }).click()]);
			await page.goto('/library/tracks');
			await prepareApprovedDesignPlayback(page);
			const snapshot = approvedDesignScreenshot(page, suffix);
			await snapshot('library');
			await snapshot('player', page.getByTestId('player-bar'));
			await navigation.getByRole('link', { name: 'Home', exact: true }).click();
			await expect(page.getByRole('link', { name: 'Catalogue fixture album', exact: true })).toBeVisible();
			await snapshot('home');
			await page.getByTestId('mini-player').getByRole('link').click();
			const favorite = page.getByRole('button', { name: 'Favorite Northern Drift', exact: true });
			await expect(favorite).toHaveAttribute('aria-pressed', 'true');
			await page.getByText('Lyrics', { exact: true }).click();
			await expect(page.locator('[aria-current="true"]')).toHaveText('Wait for the northern light');
			await snapshot('now-playing');
			await favorite.click();
			await expect(favorite).toHaveAttribute('aria-pressed', 'false');
			await expect(page.getByTestId('player-favorite-status')).toHaveText('Unstarred Northern Drift.');
		});
	});
}
