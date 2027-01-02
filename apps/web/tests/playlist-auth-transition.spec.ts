import { expect, test } from '@playwright/test';
import { installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';
import { AUTH_GENERATION_KEY, SESSION_BINDING_HEADER } from '../src/lib/auth-fence.js';
import { visualBinding } from './fixtures/signed-in-visual.js';

for (const outcome of ['control', 'expired', 'switch', 'logout', 'outage'] as const) {
	test(`queued removals across tabs: ${outcome}`, async ({ page, context }) => {
		const ids = tracks.filter((track) => track.available).slice(0, 5).map(({ mbid }) => mbid);
		await installCatalogueMocks(page);
		const api = await installPlaylistMocks(page, new PlaylistApi({
			playlists: [{ id: 'run', name: 'Morning run', track_mbids: [...ids] }]
		}));
		let binding = visualBinding, status = 200;
		await context.route('**/v1/me/likes/session', (route) => route.fulfill({ status, json: { session_binding: binding } }));
		await page.route('**/v1/me/likes/session', (route) => route.fulfill({ status, json: { session_binding: binding } }));
		const gate = Promise.withResolvers<void>();
		const sent: { id: string; binding: string | undefined }[] = [];
		const sentIds = () => sent.map(({ id }) => id);
		await page.route('**/v1/me/playlists/run/tracks/*', async (route) => {
			if (route.request().method() !== 'DELETE') return route.fallback();
			sent.push({
				id: new URL(route.request().url()).pathname.split('/').at(-1)!,
				binding: route.request().headers()[SESSION_BINDING_HEADER]
			});
			await gate.promise;
			await route.fallback();
		});
		await page.goto('/playlist/run');
		const songs = page.getByRole('list', { name: 'Morning run tracks' }).getByRole('listitem');
		await expect(songs).toHaveCount(5);
		for (let left = 4; left >= 2; left--) {
			await songs.first().getByRole('button', { name: /^More options for/ }).click();
			await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
			await expect(songs).toHaveCount(left);
		}
		await expect.poll(sentIds).toEqual(ids.slice(0, 1));
		const originalGeneration = await page.evaluate((key) => localStorage.getItem(key), AUTH_GENERATION_KEY);
		const memberChecked = outcome === 'expired' ? page.waitForResponse('**/v1/me/likes/session') : undefined;
		const tab = await context.newPage();
		await installCatalogueMocks(tab);
		if (outcome === 'logout') {
			await tab.route('**/v1/session/logout', (route) => {
				status = 401;
				return route.fulfill({ json: { ok: true } });
			});
			await tab.goto('/library');
			await tab.getByRole('button', { name: 'Account menu' }).click();
			await tab.getByRole('menuitem', { name: 'Sign out' }).click();
			await tab.waitForURL('**/login');
		} else if (outcome !== 'control') {
			const finish = '**/v1/auth/magic/finish';
			await tab.route(finish, (route) => {
				if (outcome === 'switch') {
					binding = 'E'.repeat(43);
					return route.fulfill({ json: { ok: true, email: 'b@example.test' } });
				}
				if (outcome === 'outage') status = 503;
				return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'Expired', retryable: false } });
			});
			await tab.goto('/auth/magic?token=synthetic');
			const finished = tab.waitForResponse(finish);
			await tab.getByRole('button', { name: /sign in with this link/i }).click();
			expect((await finished).status()).toBe(outcome === 'switch' ? 200 : 401);
		}
		if (outcome !== 'control') {
			await expect.poll(() => page.evaluate((key) => localStorage.getItem(key), AUTH_GENERATION_KEY)).not.toBe(originalGeneration);
		}
		gate.resolve();
		if (memberChecked) {
			const confirmation = await memberChecked;
			expect(confirmation.status()).toBe(200);
			expect(await confirmation.json()).toMatchObject({ session_binding: visualBinding });
		}
		const remaining = () => api.playlists.get('run')!.track_mbids;
		if (outcome === 'control' || outcome === 'expired') {
			await expect.poll(remaining).toEqual(ids.slice(3));
			await page.reload();
			await expect(songs).toHaveCount(2);
			expect(sentIds()).toEqual(ids.slice(0, 3));
			if (outcome === 'expired') expect(sent.slice(1).map(({ binding }) => binding)).toEqual([visualBinding, visualBinding]);
		} else {
			await expect(songs).toHaveCount(0);
			if (outcome === 'outage') await expect(page.getByText(/playlist changes may not have been saved/i)).toBeVisible();
			await expect.poll(remaining).toEqual(ids.slice(1));
			expect(sentIds()).toEqual(ids.slice(0, 1));
		}
	});
}
