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
			await installApprovedDesignFixture(page);
			await page.goto('/library');
			await expect(page.getByTestId('library-list')).toBeVisible();
			await page.getByRole('button', { name: 'Albums', exact: true }).click();
			await expect(page.getByText('Catalogue fixture album')).toBeVisible();
			const navigation = page.getByRole('navigation', { name: 'Primary', exact: true });
			await Promise.all([page.waitForURL('/home'), navigation.getByRole('link', { name: 'Home', exact: true }).click()]);
			await navigation.getByRole('link', { name: 'Your Library', exact: true }).click();
			await prepareApprovedDesignPlayback(page);
			const snapshot = approvedDesignScreenshot(page, suffix);
			await snapshot('library');
			await snapshot('player', page.getByTestId('player-bar'));

			await navigation.getByRole('link', { name: 'Home', exact: true }).click();
			await expect(page.getByRole('region', { name: 'Recent listens' }).getByRole('listitem')).toHaveCount(3);
			await snapshot('home');

			await page.getByTestId('mini-player').getByRole('link').click();
			await snapshot('now-playing');

			await page.getByRole('button', { name: 'Back', exact: true }).click();
			await page.getByRole('link', { name: 'View album', exact: true }).click();
			await expect(page.getByRole('heading', { name: 'All albums' })).toBeVisible();
			await expect(page.getByRole('searchbox', { name: 'Filter library' })).toHaveValue('Northern Drift');
			await page.getByRole('searchbox', { name: 'Filter library' }).fill('Glass Harbor');
			await page.getByRole('button', { name: 'Select', exact: true }).click();
			await page.getByRole('checkbox', { name: 'Select Glass Harbor', exact: true }).check();
			await page.getByRole('button', { name: 'Like', exact: true }).click();
			await expect(page.getByRole('region', { name: 'Favorites', exact: true }).getByRole('button', { name: /Glass Harbor/ })).toBeVisible();
		});
	});
}
