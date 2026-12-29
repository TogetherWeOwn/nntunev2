import { expect, test } from '@playwright/test';
import { hideNoSongs } from './helpers/hidden-list.js';
import { openQueue, pageAction, visitNewSongs } from './helpers/library-page.js';

const current = 'A'.repeat(43);
const contextKey = 'nntune.library.auth-context.v1';
const favoritesKey = 'nntune.library.favorites.v1.bound';
const verifier = '**/v1/me/likes/session';
test.beforeEach(({ page }) => page.addInitScript(({ current, contextKey, favoritesKey }) => {
	sessionStorage.setItem(contextKey, 'bound');
	sessionStorage.setItem('nntune.library.session-binding.v1', JSON.stringify(['bound', current]));
	localStorage.setItem(favoritesKey, '["track"]');
}, { current, contextKey, favoritesKey }));

test('a verifier outage allows Retry; replacement retires the player and keeps device data', async ({ page }) => {
	let binding = current, outage = false;
	await hideNoSongs(page);
	await page.route('**/api/library', (r) => r.fulfill({ headers: { 'x-nntune-session-binding': binding },
		json: [{ id: 'track', title: 'Scoped track', streamUrl: '/api/demo/audio' }] }));
	await page.route(verifier, (r) => r.fulfill({ status: outage ? 503 : 200, json: { session_binding: binding } }));
	await page.route('**/v1/me/likes', (r) => r.fulfill({ json: { session_binding: binding, items: [] } }));
	await page.goto('/library/tracks');
	const retry = page.getByRole('button', { name: 'Retry', exact: true });
	await page.getByRole('button', { name: 'Play New on NNTune' }).click();
	const time = () => page.getByTestId('audio-player').evaluate((el: HTMLAudioElement) => el.currentTime);
	await expect.poll(time).toBeGreaterThan(0);
	await openQueue(page);
	outage = true;
	await pageAction(page, 'Refresh');
	await expect(retry).toBeVisible();
	await expect(page.getByTestId('library-item')).toHaveCount(0);
	outage = false;
	await retry.click();
	await expect(page.getByRole('button', { name: 'Like Scoped track', exact: true })).toBeVisible();

	outage = true;
	await page.getByTestId('shell-rail').getByRole('link', { name: /^Liked Songs/ }).click();
	const again = page.getByRole('main').getByRole('button', { name: 'Try again', exact: true });
	await expect(again).toBeVisible();
	const before = await time();
	await expect.poll(time).toBeGreaterThan(before);
	outage = false;
	await again.click();
	await expect(page.getByText('Nothing liked yet')).toBeVisible();

	await visitNewSongs(page);
	await expect(page.getByTestId('library-item')).toHaveCount(1);
	await page.evaluate(() => {
		const setItem = Storage.prototype.setItem;
		Storage.prototype.setItem = function (key, value) {
			if (key === 'nntune.library.auth-transition.v1') document.body.dataset.authBroadcast = 'true';
			setItem.call(this, key, value);
		};
	});
	binding = 'E'.repeat(43);
	await pageAction(page, 'Refresh');
	await expect(page.getByRole('alert')).toContainText('Your session changed');
	for (const id of ['queue-item', 'library-item', 'audio-player']) await expect(page.getByTestId(id)).toHaveCount(0);
	expect(await page.evaluate((key) => [localStorage.getItem(key), document.body.dataset.authBroadcast], favoritesKey))
		.toEqual(['["track"]', undefined]);
});

test('a verifier outage offers Retry on Home, which also brings back what is saved', async ({ page }) => {
	let outage = true;
	await page.addInitScript((items) => localStorage.setItem('nntune.library.saved.v1.bound', items),
		JSON.stringify([{ kind: 'album', id: '00000000-0000-4000-8000-000000000001', title: 'Saved album', subtitle: 'Artist', artPath: null, savedAt: 1 }]));
	const fail = Promise.withResolvers<void>();
	await page.route('**/api/library', (r) => r.fulfill({ headers: { 'x-nntune-session-binding': current },
		json: [{ id: 'track', title: 'Scoped track' }] }));
	await page.route(verifier, (r) => fail.promise.then(() => r.fulfill({ status: outage ? 503 : 200, json: { session_binding: current } })));
	const checking = page.waitForRequest(verifier);
	await page.goto('/home');
	const row = page.getByText('Scoped track', { exact: true });
	const gatedRegion = page.getByRole('region', { name: 'Library collections' });
	await checking;
	await expect(row.or(gatedRegion)).toHaveCount(0);
	fail.resolve();
	await expect(page.getByRole('alert')).toContainText('Could not verify your library session');
	const kept = page.getByTestId('library-sidebar').getByRole('link', { name: /Saved album/ });
	await expect(row.or(gatedRegion).or(kept)).toHaveCount(0);
	outage = false;
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expect(kept).toBeVisible();
	const discovery = page.getByRole('region', { name: 'Discover your library' });
	await expect(discovery.getByRole('link', { name: 'Scoped track', exact: true })).toBeVisible();
});
