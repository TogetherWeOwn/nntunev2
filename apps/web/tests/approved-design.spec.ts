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
			// Home greets by hour, and the approved snapshots were taken in the evening.
			await page.clock.setFixedTime(new Date('2026-01-01T20:00:00Z'));
			await installApprovedDesignFixture(page);
			await page.goto('/library/tracks');
			await expect(page.getByTestId('library-list')).toBeVisible();
			await page.getByRole('button', { name: 'Albums', exact: true }).click();
			await expect(page.getByText('Catalogue fixture album')).toBeVisible();
			const navigation = page.getByRole('navigation', { name: 'Primary', exact: true });
			await Promise.all([page.waitForURL('/home'), navigation.getByRole('link', { name: 'Home', exact: true }).click()]);
			await page.goto('/library/tracks?view=albums');
			await prepareApprovedDesignPlayback(page);
			const snapshot = approvedDesignScreenshot(page, suffix);
			await snapshot('library');
			await snapshot('player', page.getByTestId('player-bar'));
			await navigation.getByRole('link', { name: 'Home', exact: true }).click();
			const recent = page.getByRole('region', { name: 'Recent listens' });
			await expect(recent.getByRole('listitem')).toHaveCount(3);
			await expect(recent.getByRole('link', { name: /Night Train to Bergen/ })).toHaveAttribute('href', '/library?track=night&t=0');
			await snapshot('home');
			await snapshot('home-recent', recent);
			await expect(page.getByRole('region', { name: 'Liked tracks' }).getByRole('link', { name: /Northern Drift/ })).toBeVisible();
			await page.getByTestId('mini-player').getByRole('link').click();
			const favorite = page.getByRole('button', { name: 'Favorite Northern Drift', exact: true });
			await expect(favorite).toHaveAttribute('aria-pressed', 'true');
			await page.getByText('Lyrics', { exact: true }).click();
			await expect(page.locator('[aria-current="true"]')).toHaveText('Wait for the northern light');
			await snapshot('now-playing');
			await favorite.click();
			await expect(favorite).toHaveAttribute('aria-pressed', 'false');
			await expect(page.getByTestId('player-favorite-status')).toHaveText('Unstarred Northern Drift.');
			await page.getByRole('button', { name: 'Back', exact: true }).click();
			await page.getByRole('link', { name: /Catalogue fixture album/ }).click();
			await expect(page.getByRole('heading', { name: 'All albums' })).toBeVisible();
			await expect(page.getByRole('searchbox', { name: 'Filter library' })).toHaveValue('Catalogue fixture album');
			await page.getByRole('searchbox', { name: 'Filter library' }).fill('Glass Harbor');
			await page.getByRole('button', { name: 'Select', exact: true }).click();
			await page.getByRole('checkbox', { name: 'Select Glass Harbor', exact: true }).check();
			await page.getByRole('button', { name: 'Like', exact: true }).click();
			await expect(page.getByRole('region', { name: 'Favorites', exact: true }).getByRole('button', { name: /Glass Harbor/ })).toBeVisible();
		});
	});
}
