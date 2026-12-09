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

// Shell extras (Install app, Language, Explicit, shortcuts and help entries).
const openShellPage = async (page: Page, path: string) => {
	await page.goto(path);
	await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
};

const openAccountMenu = async (page: Page) => {
	await page.getByRole('button', { name: 'Account menu' }).click();
	return page.getByRole('menu');
};

test('account menu offers install, shortcuts, help and support', async ({ page }) => {
	await openShellPage(page, '/settings');
	const menu = await openAccountMenu(page);
	await expect(menu.getByRole('menuitem', { name: 'Install app' })).toHaveAttribute('href', '/install');
	await expect(menu.getByRole('menuitem', { name: 'Keyboard shortcuts' })).toHaveAttribute('href', '/settings');
	await expect(menu.getByRole('menuitem', { name: 'Help' })).toHaveAttribute('href', /^https:\/\/github\.com\/TogetherWeOwn\/nntunev2\//);
	await expect(menu.getByRole('menuitem', { name: 'Support' })).toHaveAttribute('href', 'mailto:support@nntune.com');
});

test('Keyboard shortcuts opens the dialog every time, from any page', async ({ page }) => {
	await openShellPage(page, '/install');
	for (let visit = 0; visit < 2; visit++) {
		await (await openAccountMenu(page)).getByRole('menuitem', { name: 'Keyboard shortcuts' }).click();
		await expect(page).toHaveURL(/\/settings$/);
		await expect(page.getByTestId('shortcuts-dialog')).toBeVisible();
		await page.getByTestId('shortcuts-close').click();
		await expect(page.getByTestId('shortcuts-dialog')).toHaveCount(0);
	}
});

test('Install app runs the browser prompt when one was offered, else shows manual steps', async ({ page }) => {
	await openShellPage(page, '/install');
	await expect(page.getByText('Safari on Mac')).toBeVisible();
	// The page listens only once it has mounted, so offer the prompt until the button shows up.
	await expect(async () => {
		await page.evaluate(() => {
			const offer = Object.assign(new Event('beforeinstallprompt', { cancelable: true }), {
				prompt: () => { (window as unknown as { prompted: boolean }).prompted = true; return Promise.resolve(); },
				userChoice: Promise.resolve({ outcome: 'accepted' })
			});
			window.dispatchEvent(offer);
		});
		await expect(page.getByRole('button', { name: 'Install app' })).toBeVisible({ timeout: 500 });
	}).toPass();
	await page.getByRole('button', { name: 'Install app' }).click();
	await expect.poll(() => page.evaluate(() => (window as unknown as { prompted?: boolean }).prompted)).toBe(true);
});

test('language and explicit-content choices stay on this browser', async ({ page }) => {
	await openShellPage(page, '/settings');
	await page.getByLabel('Display language').selectOption('es');
	await expect(page.getByRole('heading', { name: 'Ajustes', level: 1 })).toBeVisible();
	await page.getByRole('switch', { name: 'Permitir contenido explícito' }).click();
	await page.reload();
	await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
	await expect(page.getByRole('switch', { name: 'Permitir contenido explícito' })).toHaveAttribute('aria-checked', 'false');
	await expect((await openAccountMenu(page)).getByRole('menuitem', { name: 'Cuenta' })).toBeVisible();
});
