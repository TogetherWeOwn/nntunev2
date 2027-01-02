import { expect, test, type Page } from '@playwright/test';
import { hideNoSongs } from './helpers/hidden-list.js';

const CONTEXT = 'library-songs-fixture';
const BINDING = 'A'.repeat(43);
const RELEASE = '5b11f4ce-a62d-471e-81fc-a69a8278c7da';
const songs = Array.from({ length: 40 }, (_, index) => ({
	id: `song-${index}`, like_target_id: `song-${index}`, title: `Song ${index}`, artist: 'Mira Vale', artist_mbid: RELEASE,
	release: 'Night Drive', release_mbid: RELEASE, duration_ms: 180_000 + index * 1000
}));

async function seed(page: Page, likes: unknown[] = []): Promise<void> {
	await page.addInitScript(({ context, binding }) => {
		sessionStorage.setItem('nntune.library.auth-context.v1', context);
		sessionStorage.setItem('nntune.library.session-binding.v1', JSON.stringify([context, binding]));
	}, { context: CONTEXT, binding: BINDING });
	await hideNoSongs(page);
	await page.route('**/api/library', (route) => route.fulfill({ headers: { 'x-nntune-session-binding': BINDING }, json: songs }));
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: { session_binding: BINDING, items: likes } }));
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: BINDING, items: [] } }));
	await page.route('**/v1/me/taste/session', (route) => route.fulfill({ json: { session_binding: BINDING, items: [] } }));
}

test('New on NNTune plays from the round Play and from a double-clicked row', async ({ page }) => {
	await seed(page);
	await page.goto('/library/tracks');
	await expect(page.getByRole('heading', { name: 'New on NNTune' })).toBeVisible();
	await expect(page.getByTestId('library-item')).toHaveCount(40);

	await page.getByRole('button', { name: 'Play New on NNTune' }).click();
	await expect(page.getByTestId('library-item').first()).toHaveAttribute('aria-current', 'true');

	await page.getByTestId('library-item').nth(3).dblclick();
	await expect(page.getByTestId('library-item').nth(3)).toHaveAttribute('aria-current', 'true');
	await expect(page.getByTestId('library-item').first()).not.toHaveAttribute('aria-current', 'true');
});

test('a shared link scrolls to its row and highlights it', async ({ page }) => {
	await seed(page);
	await page.goto('/library/tracks?track=song-35&t=0');
	const row = page.locator('[data-testid="library-item"][data-id="song-35"]');
	await expect(row).toHaveAttribute('data-highlighted', '');
	await expect(row).toBeInViewport();
});

test('Liked Songs with nothing hearted shows the empty state', async ({ page }) => {
	await seed(page);
	await page.goto('/library/liked');
	await expect(page.getByRole('heading', { name: 'Liked Songs' }).first()).toBeVisible();
	await expect(page.getByRole('heading', { name: 'Nothing liked yet' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Browse music' })).toHaveAttribute('href', '/search');
});
