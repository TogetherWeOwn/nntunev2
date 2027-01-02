import { expect, test } from '@playwright/test';
import { albums, artists, installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';

for (const delayed of ['mix', 'release']) {
	test(`Home waits for the current library on remount and drops a late ${delayed}`, async ({ page }) => {
		await installCatalogueMocks(page);
		const first = artists[0]!, next = artists[1]!;
		let artist = first;
		const library = Promise.withResolvers<void>();
		const late = Promise.withResolvers<void>();
		let requested = false;
		const filters: string[] = [];
		await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
		await page.route('**/v1/me/library', async (route) => {
			const row = artist;
			if (row === next) await library.promise;
			await route.fulfill({ json: { items: [{
				kind: 'artist', id: row.mbid, title: row.name, subtitle: 'Artist', art_path: null, saved_at: 1, pinned_at: null
			}] } });
		});
		await page.route('**/v1/me/mixes*', async (route) => {
			const id = new URL(route.request().url()).searchParams.get('follow');
			if (id) filters.push(id);
			if (id === first.mbid && delayed === 'mix') {
				requested = true;
				await late.promise;
			}
			return route.fulfill({ json: { mixes: id ? [{
				id: 'daily-1', kind: 'daily', title: 'Mix ' + id, tracks: [tracks[0]], missing: []
			}] : [] } });
		});
		await page.route('**/v1/new-releases*', async (route) => {
			const query = new URL(route.request().url()).searchParams;
			const id = query.get('artists');
			if (!id || query.get('limit') === '8') return route.fulfill({ json: { items: [] } });
			filters.push(id);
			if (id === first.mbid && delayed === 'release') {
				requested = true;
				await late.promise;
			}
			await route.fulfill({ json: { items: [{ ...albums[0], title: 'Release ' + id, available: true }] } });
		});
		const quick = page.getByRole('list', { name: 'Quick access' });
		const home = page.getByRole('main');
		const bar = page.getByTestId('shell-topbar');
		await page.goto('/home');
		try {
			await expect(quick.getByRole('link', { name: first.name })).toBeVisible();
			const visible = delayed === 'mix' ? 'Release ' : 'Mix ';
			await expect(home.getByRole('link', { name: visible + first.mbid })).toBeVisible();
			await expect.poll(() => requested).toBe(true);
			await bar.getByRole('link', { name: 'Browse', exact: true }).click();
			await expect(quick).toHaveCount(0);
			artist = next;
			filters.length = 0;
			await bar.getByRole('link', { name: 'Home', exact: true }).click();
			await expect(home.getByRole('heading', { name: 'Discover your library' })).toBeVisible();
			await expect(quick.getByRole('link', { name: first.name })).toHaveCount(0);
			await expect(home.getByRole('link', { name: 'Mix ' + first.mbid })).toHaveCount(0);
			await expect(home.getByRole('link', { name: 'Release ' + first.mbid })).toHaveCount(0);
			library.resolve();
			await expect(quick.getByRole('link', { name: next.name })).toBeVisible();
			await expect(home.getByRole('link', { name: 'Mix ' + next.mbid })).toBeVisible();
			await expect(home.getByRole('link', { name: 'Release ' + next.mbid })).toBeVisible();
			late.resolve();
			await page.waitForLoadState('networkidle');
			expect(filters).not.toContain(first.mbid);
			await expect(home.getByRole('link', { name: 'Mix ' + first.mbid })).toHaveCount(0);
			await expect(home.getByRole('link', { name: 'Mix ' + next.mbid })).toBeVisible();
			await expect(home.getByRole('link', { name: 'Release ' + first.mbid })).toHaveCount(0);
			await expect(home.getByRole('link', { name: 'Release ' + next.mbid })).toBeVisible();
		} finally {
			library.resolve();
			late.resolve();
		}
	});
}
