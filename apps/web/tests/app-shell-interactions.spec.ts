import { expect, test,  type Page } from '@playwright/test';
import { libraryAudioUrl, mockLibraryAudio } from './helpers/library-test-audio.js';

/**
 * App-shell interaction acceptance: keyboard traversal of the Account
 * menu, the per-toast Undo action on the Liked page, history buttons and
 * the right pane.
 *
 * This file lives next to the protected NAV contract
 * (app-shell-navigation.spec.ts, Builder-may-not-edit): new interaction
 * coverage lands here so the NAV pins stay untouched. No test imports
 * project code; every locator names rendered UI and every failure message
 * states the expected UI and the Builder's next action.
 *
 * Run focused (from apps/web):
 *   pnpm exec playwright test app-shell-interactions
 */

const PRESENCE_TIMEOUT = 3000;
const SHELL_BUILDER = 'Builder (app shell): see the v2 contract in app-shell-navigation.spec.ts.';

const LIBRARY_ITEMS = [
	{ id: 'nav-track-1', title: 'Navigation Song One', artist: 'Shell Band' },
	{ id: 'nav-track-2', title: 'Navigation Song Two', artist: 'Shell Band' }
];

// Device-local favorites are scoped by the session auth context; seeding a
// fixed context plus its favorites key renders the Liked page populated
// without touching project code.
const FAVORITES_CONTEXT = 'shell-interactions';
const FAVORITES_KEY = `nntune.library.favorites.v1.${FAVORITES_CONTEXT}`;

async function mockLibrary(page: Page, status: number, body: unknown): Promise<void> {
	await page.route('**/api/library', (route) =>
		route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) })
	);
}

async function seedFavorites(page: Page, ids: string[]): Promise<void> {
	await page.addInitScript(
		({ key, context, favoriteIds }) => {
			sessionStorage.setItem('nntune.library.auth-context.v1', context);
			localStorage.setItem(key, JSON.stringify(favoriteIds));
		},
		{ key: FAVORITES_KEY, context: FAVORITES_CONTEXT, favoriteIds: ids }
	);
}

// [gate: app shell]
test('Liked Undo restores only its own track and dismisses only its toast', async ({
	page
}) => {
	await mockLibrary(page, 200, LIBRARY_ITEMS);
	await seedFavorites(page, ['nav-track-1', 'nav-track-2']);
	await page.goto('/library/liked', { waitUntil: 'load' });

	const removeOne = page.getByRole('button', { name: 'Remove Navigation Song One from Liked' });
	const removeTwo = page.getByRole('button', { name: 'Remove Navigation Song Two from Liked' });
	await expect(
		removeOne,
		`expected a populated Liked list with a remove control per track. ${SHELL_BUILDER}`
	).toBeVisible();
	await expect(removeTwo).toBeVisible();

	await removeOne.click();
	const toastOne = page.getByTestId('toast').filter({ hasText: 'Navigation Song One' });
	await expect(
		toastOne,
		'expected the first removal to raise its own Undo toast'
	).toBeVisible({ timeout: PRESENCE_TIMEOUT });
	await removeTwo.click();
	const toastTwo = page.getByTestId('toast').filter({ hasText: 'Navigation Song Two' });
	await expect(toastTwo, 'expected the second removal to raise its own Undo toast').toBeVisible({
		timeout: PRESENCE_TIMEOUT
	});

	// Undo runs the toast action, then dismisses only the clicked toast.
	await toastOne.getByRole('button', { name: 'Undo' }).click();
	await expect(
		removeOne,
		'expected Undo to restore only the first removed track to the Liked list'
	).toBeVisible({ timeout: PRESENCE_TIMEOUT });
	await expect(toastOne, 'expected Undo to dismiss only its own toast').toHaveCount(0);
	await expect(
		toastTwo,
		'expected the second toast to survive the first Undo within the 8s window'
	).toBeVisible();
	await expect(
		removeTwo,
		'expected the second track to stay removed after the first Undo'
	).toHaveCount(0);

	await toastTwo.getByRole('button', { name: 'Undo' }).click();
	await expect(removeTwo, 'expected the second Undo to restore the second track').toBeVisible({
		timeout: PRESENCE_TIMEOUT
	});
	await expect(
		page.getByTestId('toast'),
		'expected both toasts dismissed after both Undos'
	).toHaveCount(0);
});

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
	await page.getByRole('button', { name: 'Play displayed from the top' }).click();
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
