import { expect, test, type Page } from '@playwright/test';
import { libraryAudioUrl, mockLibraryAudio } from './helpers/library-test-audio.js';

/**
 * App-shell interaction acceptance: history buttons and the right pane.
 *
 * This file lives next to the protected NAV contract
 * (app-shell-navigation.spec.ts, Builder-may-not-edit): new interaction
 * coverage lands here so the NAV pins stay untouched. No test imports
 * project code; every locator names rendered UI.
 *
 * Run focused (from apps/web):
 *   pnpm exec playwright test app-shell-interactions
 */

async function mockLibrary(page: Page, status: number, body: unknown): Promise<void> {
	await page.route('**/api/library', (route) =>
		route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) })
	);
}

test('history buttons follow app navigation and the player bar switches the right pane', async ({ page }) => {
	const first = '11111111-2222-4333-8444-555555555551';
	const artist = '33333333-3333-4333-8333-333333333333';
	await mockLibraryAudio(page);
	await mockLibrary(page, 200, [
		{ id: first, title: 'Pane Song One', artist: 'Shell Band', streamUrl: libraryAudioUrl('one') },
		{ id: 'pane-two', title: 'Pane Song Two', artist: 'Shell Band', streamUrl: libraryAudioUrl('two') }
	]);
	await page.route(`**/v1/tracks/${first}`, (route) =>
		route.fulfill({ json: { mbid: first, title: 'Pane Song One', artist_mbid: artist } })
	);
	await page.goto('/library/tracks');
	const back = page.getByRole('button', { name: 'Go back', exact: true });
	const forward = page.getByRole('button', { name: 'Go forward', exact: true });
	await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
	await expect(back).toBeDisabled();
	await expect(forward).toBeDisabled();
	await page.getByRole('button', { name: 'Play New on NNTune' }).click();
	await page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true }).click();
	await expect(page).toHaveURL(/\/home$/);
	await back.click();
	await expect(page).toHaveURL(/\/library\/tracks$/);
	await expect(back).toBeDisabled();
	await forward.click();
	await expect(page).toHaveURL(/\/home$/);
	await expect(forward).toBeDisabled();

	const bar = page.getByTestId('player-bar');
	const nowToggle = bar.getByRole('button', { name: 'Now playing view', exact: true });
	const queueToggle = bar.getByRole('button', { name: 'Queue', exact: true });
	const panel = page.getByTestId('right-panel');
	await expect(panel).toHaveCount(0);
	await nowToggle.click();
	await expect(panel.getByRole('region', { name: 'About the artist' }).getByRole('link', { name: 'Shell Band' }))
		.toHaveAttribute('href', `/artist/${artist}`);
	await expect(panel.getByRole('region', { name: 'Next in queue' })).toContainText('Pane Song Two');
	await panel.getByRole('button', { name: 'Open queue' }).click();
	await expect(panel.getByRole('heading', { name: 'Queue', exact: true })).toBeVisible();
	await expect(queueToggle).toBeFocused();
	await expect(nowToggle).toHaveAttribute('aria-pressed', 'false');
	await nowToggle.click();
	await expect(queueToggle).toHaveAttribute('aria-pressed', 'false');
	await expect(panel.getByRole('heading', { name: 'Queue', exact: true })).toHaveCount(0);
	await nowToggle.click();
	await expect(panel).toHaveCount(0);
});
