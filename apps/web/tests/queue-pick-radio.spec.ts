import { expect, test } from '@playwright/test';
import { installCatalogueMocks, tracks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';

test('a song picked in the queue panel is not replaced by a radio that answers later', async ({ page }) => {
	const [first, second, late] = [tracks[0]!, tracks[1]!, tracks[6]!];
	expect([first, second, late].every((track) => track.available)).toBe(true);
	await installCatalogueMocks(page);
	await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'p1', name: 'Road trip', track_mbids: [first.mbid, second.mbid] }] }));
	await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: [] } }));
	await page.route('**/v1/me/taste-exclusions', (route) => route.fulfill({ json: { items: [] } }));
	let release!: () => void;
	const held = new Promise<void>((resolve) => (release = resolve));
	let asked = false;
	await page.route('**/v1/radio?*', async (route) => {
		asked = true;
		await held;
		await route.fulfill({ json: { seeds: [], items: [{ ...late, track_id: late.mbid }] } });
	});
	const nowPlaying = page.getByRole('link', { name: /Now Playing$/ });
	await page.goto('/playlist/p1');
	await page.getByRole('button', { name: `1. Play ${first.title}`, exact: true }).click();
	await expect(nowPlaying).toContainText(`${first.title} — `);
	await page.getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Start playlist radio' }).click();
	await expect.poll(() => asked).toBe(true);
	await page.keyboard.press('Alt+Shift+KeyQ');
	await expect(page).toHaveURL(/\/queue$/);
	await page.getByRole('button', { name: new RegExp(`^Play ${second.title.replace(/[()]/g, '\\$&')} — `) }).click();
	await expect(nowPlaying).toContainText(`${second.title} — `);
	release();
	await page.waitForTimeout(1500);
	await expect(nowPlaying).toContainText(`${second.title} — `);
});
