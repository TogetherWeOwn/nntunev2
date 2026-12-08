import { expect, test } from '@playwright/test';
import { expectVisual, mockVisualApi, visualBinding, visualRelease, visualViewports } from '../signed-in-visual.js';

test.use({ locale: 'en-US', timezoneId: 'UTC', reducedMotion: 'reduce' });

for (const { name, width, height, colorScheme } of visualViewports) {
	test(`member screens at ${name}`, async ({ page }) => {
		test.setTimeout(60_000);
		await page.setViewportSize({ width, height });
		await page.emulateMedia({ colorScheme });
		await page.addInitScript(() => matchMedia('(prefers-color-scheme: light)').matches && localStorage.setItem('nntune:appearance:v1', 'system'));
		await page.clock.setFixedTime(new Date('2029-12-15T12:00:00Z'));
		await mockVisualApi(page);

		const library = [
			{ id: 'Job_A', title: 'Harbor Lights', artist: 'North Quay' },
			{ id: 'Job_B', title: 'The Last Ferry', artist: 'North Quay' }
		];
		await page.route('**/api/library', (route) => route.fulfill({
			headers: { 'x-nntune-session-binding': visualBinding }, json: library
		}));
		await page.route('**/v1/me/subscription', (route) => route.fulfill({ json: {
			state: 'active', planId: 'plus', status: 'active', currentPeriodEnd: '2030-01-01T00:00:00Z',
			graceUntil: null, cancelAtPeriodEnd: false
		} }));
		await page.route('**/v1/me/usage', (route) => route.fulfill({ json: {
			period: '2029-12', streamSecondsMonth: 29 * 3600, resetsAt: '2030-01-01T00:00:00Z'
		} }));
		await page.route('**/v1/me/invites', (route) => route.fulfill({ json: {
			paid_seconds: 7_776_000, required_paid_seconds: 7_776_000, entitled: true, eligible: true,
			per_window_limit: 1, open_window: null, next_window: null
		} }));
		await page.route('**/v1/me/invites/history', (route) =>
			route.fulfill({ json: { invites: [], next_cursor: null } })
		);
		await page.route('**/v1/me/likes', (route) =>
			route.fulfill({ json: { session_binding: visualBinding, items: [] } })
		);
		await page.route('**/v1/me/history', (route) => route.fulfill({ json: { items: [] } }));
		await page.addInitScript((binding) => {
			if (location.pathname !== '/library/liked') return;
			const scope = 'visual-listener';
			sessionStorage.setItem('nntune.library.auth-context.v1', scope);
			sessionStorage.setItem('nntune.library.session-binding.v1', JSON.stringify([scope, binding]));
			localStorage.setItem(`nntune.library.favorites.v1.${scope}`, JSON.stringify(['Job_A']));
		}, visualBinding);
		await page.route('**/v1/me/track-requests', (route) => route.fulfill({ json: {
			eligible: true, quota: { limit: 5, used: 0, remaining: 5, resets_at: 1_893_456_000 },
			requests: [], session_binding: visualBinding
		} }));
		await page.route('**/v1/track-requests/search', (route) =>
			route.fulfill({ json: { releases: [visualRelease] } })
		);
		await page.route('**/v1/track-requests/release', (route) => route.fulfill({ json: {
			release: { ...visualRelease, available: false },
			tracks: [{
				recording_mbid: '00000000-0000-4000-8000-000000000002', title: 'The Last Ferry',
				duration_ms: 187_000, medium_no: 1, track_no: 1, available: false
			}]
		} }));

		const main = page.getByRole('main');
		await page.goto('/settings');
		await expectVisual(page, main.getByRole('region', { name: 'Your Library' }), `settings-${name}`);

		const found = {
			query: 'quay', albums: [],
			artists: [{ mbid: '10000000-0000-4000-8000-000000000001', name: 'North Quay', type: 'Group', country: 'GB' }],
			tracks: library.map(({ title, artist }, index) => ({
				mbid: `40000000-0000-4000-8000-00000000000${index + 1}`, title, artist, duration_ms: 200_000 + index * 20_000, available: index === 0
			}))
		};
		await page.route('**/v1/search*', (route) => route.fulfill({
			json: new URL(route.request().url()).searchParams.get('q') === 'quay' ? found : { ...found, artists: [], tracks: [] }
		}));
		await page.goto('/search?q=quay');
		await expect(main.getByText('Harbor Lights')).toBeVisible();
		await expectVisual(page, main, `search-results-${name}`);

		await main.getByRole('combobox', { name: 'Search songs, artists and albums' }).fill('Nothing here');
		await main.getByRole('combobox', { name: 'Search songs, artists and albums' }).press('Enter');
		await expect(main.getByText('No results for “Nothing here”')).toBeVisible();
		await expectVisual(page, main, `search-empty-${name}`);

		await page.route('**/v1/search*', (route) => route.fulfill({ status: 503, json: {} }), { times: 1 });
		await page.reload();
		await expect(main.getByRole('alert')).toBeVisible();
		await expectVisual(page, main, `search-error-${name}`);

		await page.goto('/account/billing');
		await expect(main.getByRole('progressbar')).toBeVisible();
		await expectVisual(page, page.locator('.nt-signed-page'), `billing-${name}`);

		await page.goto('/account/security');
		await expect(main.getByRole('button', { name: 'Sign out everywhere' })).toBeVisible();
		await expectVisual(page, page.locator('.nt-signed-page'), `account-security-${name}`);

		await page.goto('/account/invites');
		await expect(main.getByText('No invites issued yet.')).toBeVisible();
		await expectVisual(page, main, `member-invites-${name}`);

		await page.goto('/library/liked');
		const likes = main.getByRole('region', { name: 'Liked Songs' });
		await expect(likes.getByRole('button', { name: 'Import device favorites' })).toBeVisible();
		await expectVisual(page, main, `favorites-import-${name}`);

		await page.goto('/library/recent');
		await expect(main.getByText('No recent plays yet.')).toBeVisible();
		await expectVisual(page, main, `recent-${name}`);

		await page.goto('/requests');
		await main.getByRole('combobox', { name: 'Search songs, artists and albums' }).fill('Harbor Echoes');
		await main.getByRole('button', { name: 'Search', exact: true }).click();
		await main.getByRole('button', { name: 'Harbor Echoes' }).click();
		const release = main.getByRole('region', { name: 'Harbor Echoes' });
		await expect(release.getByText('The Last Ferry')).toBeVisible();
		await expectVisual(page, release, `release-detail-${name}`);
	});
}
