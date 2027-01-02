import { expect, test } from '@playwright/test';
import { expectVisual, mockVisualApi, visualBinding, visualRelease, visualViewports } from './fixtures/signed-in-visual.js';

test.use({ locale: 'en-US', timezoneId: 'UTC', reducedMotion: 'reduce' });

for (const { name, width, height, colorScheme } of visualViewports) {
	test(`admin screens at ${name}`, async ({ page }) => {
		await page.setViewportSize({ width, height });
		await page.emulateMedia({ colorScheme });
		await page.addInitScript(() => matchMedia('(prefers-color-scheme: light)').matches && localStorage.setItem('nntune:appearance:v1', 'system'));
		const now = new Date('2029-12-15T12:00:00Z');
		await page.clock.setFixedTime(now);
		await mockVisualApi(page);

		await page.route('**/v1/admin/invites', (route) => route.fulfill({ json: {
			invites: [{ id: 17, issued_by: 'Abcdefghijkl01234-__gA', status: 'active', expires_at: 1_893_456_000 }]
		} }));
		await page.route('**/v1/admin/users/fixture-owner/invite-tree', (route) => route.fulfill({ json: {
			user_id: 'fixture-owner', inviter_id: null, invitee_ids: ['fixture-member'], next_cursor: null
		} }));
		const seconds = now.getTime() / 1000;
		await page.route('**/v1/admin/invite-windows', (route) => route.fulfill({
			headers: { date: now.toUTCString() },
			json: { windows: [
				{ id: 2, starts_at: seconds + 3600, ends_at: seconds + 7200, note: 'Upcoming window' },
				{ id: 1, starts_at: seconds - 7200, ends_at: seconds - 3600, note: 'Previous window' }
			] }
		}));
		await page.route('**/v1/admin/settings', (route) => route.fulfill({ json: {
			settings: { invite_member_min_paid_months: 3, invite_member_per_window: 2, invite_default_expiry_days: 7 }
		} }));
		await page.route('**/v1/admin/plan-streams', (route) => route.fulfill({ json: { plans: [
			{ plan_id: 'plus', max_concurrent_streams: 1 }, { plan_id: 'pro', max_concurrent_streams: 2 }
		] } }));
		await page.route('**/v1/admin/api-playback', (route) => route.fulfill({ json: {
			switch: false, approved_total: 1, holders_total: 2, would_lose_total: 1,
			holders: [
				{ user_id: 'fixture-member', approved: false, last_used_at: 1_891_000_000, keys: 2 },
				{ user_id: 'fixture-owner', approved: true, last_used_at: null, keys: 0 }
			]
		} }));
		await page.route('**/v1/admin/ripping-suspects', (route) => route.fulfill({ json: {
			enabled: true, window_days: 7, truncated: false,
			suspects: [{ user_id: 'fixture-ripper', strong: true, plays: 400, hours: 130, findings: [
				{ pattern: 'all_day', detail: '20+ hours of audio a day on each of 3 days in a row' },
				{ pattern: 'hosting_network', detail: '15 of 20 plays came from cloud or hosting networks' }
			] }]
		} }));
		await page.route('**/v1/admin/track-requests', (route) => route.fulfill({ json: {
			session_binding: visualBinding,
			requests: [{
				id: 'AbCdEfGhIjKlMnOpQrStUv', mbid: visualRelease.mbid, title: visualRelease.title,
				artist_name: visualRelease.artist_name, kind: 'release', status: 'open',
				created_at: 1_891_000_000, resolved_at: null, supporters: 2, revision: 1, reopened: false, wanted: []
			}, {
				id: 'BbCdEfGhIjKlMnOpQrStUv', mbid: '7a1c0e1e-0000-4000-8000-0000000000a1', title: 'Low Water',
				artist_name: visualRelease.artist_name, kind: 'recording', status: 'open',
				created_at: 1_891_000_000, resolved_at: null, supporters: 3, revision: 0, reopened: false,
				wanted: [
					{ release_mbid: visualRelease.mbid, place: { medium_no: 2, track_no: 1 }, published: false,
						edition: { title: visualRelease.title, disambiguation: 'deluxe edition', year: 2026 } },
					{ release_mbid: null, place: null, published: false, edition: null }
				]
			}]
		} }));
		await page.route('**/v1/admin/track-request-usage/fixture-member', (route) => route.fulfill({ json: {
			user_id: 'fixture-member', used: 3, limit: 5, period_start: 1_893_456_000, period_end: 1_896_134_400
		} }));
		await page.route('**/v1/admin/plan-features', (route) => route.fulfill({ json: {
			session_binding: visualBinding,
			plans: [{ plan_id: 'plus', features: { track_requests: {
				enabled: true, monthly_quota: 5, updated_at: 1_891_000_000, revision: 1
			} } }, { plan_id: 'pro', features: { track_requests: {
				enabled: true, monthly_quota: -1, updated_at: 1_891_000_000, revision: 1
			} } }]
		} }));

		const main = page.getByRole('main');
		await page.goto('/admin/invites');
		await expect(main.getByRole('list', { name: 'Invite results' })).toBeVisible();
		await expectVisual(page, main, `invite-ledger-${name}`);

		await page.goto('/admin/invites/issue');
		await expect(main.getByRole('button', { name: 'Create invite' })).toBeVisible();
		await expectVisual(page, main, `issue-invite-${name}`);

		await page.goto('/admin/invite-windows');
		await expect(main.getByRole('button', { name: 'Cancel window #2' })).toBeVisible();
		await expect(main.getByRole('listitem', { name: 'Window #1 · Ended' })).toBeVisible();
		await expectVisual(page, main, `invite-windows-${name}`);

		await page.goto('/admin/invite-policy');
		await expect(main.getByRole('form')).toHaveCount(5);
		await expectVisual(page, main, `invite-policy-${name}`);

		await page.goto('/admin/invites/tree');
		await main.getByLabel('Exact user ID').fill('fixture-owner');
		await main.getByRole('button', { name: 'Look up user' }).click();
		await expect(main.getByRole('button', { name: 'fixture-member' })).toBeVisible();
		await expectVisual(page, main, `invite-tree-${name}`);

		await page.goto('/admin/track-requests');
		await expect(main.getByRole('region', { name: 'Plan features' })).toBeVisible();
		const table = main.getByRole('region', { name: 'Track request queue' });
		await expect(table.getByRole('rowheader', { name: visualRelease.title })).toBeVisible();
		await expectVisual(page, main, `request-queue-${name}`);

		await main.getByLabel('Member ID').fill('fixture-member');
		await main.getByRole('button', { name: 'Look up' }).click();
		await expect(main.getByRole('definition').filter({ hasText: '3 of 5' })).toBeVisible();
		await expectVisual(page, main.getByRole('region', { name: 'Member usage' }), `request-usage-${name}`);

		if (width === 375) {
			await table.press('ArrowRight');
			await expect(table.getByRole('button', { name: /Harbor Echoes/ }).first()).toBeEnabled();
			await expect.poll(() => table.evaluate((element) => element.scrollLeft)).toBeGreaterThan(0);
		}
	});
}
