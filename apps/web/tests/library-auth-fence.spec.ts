import { expect, test } from '@playwright/test';
import { openQueue, pageAction, visitNewSongs } from './helpers/library-page.js';

const current = 'A'.repeat(43);
const contextKey = 'nntune.library.auth-context.v1';
const favoritesKey = 'nntune.library.favorites.v1.bound';
const verifier = '**/v1/me/likes/session';
test.beforeEach(({ page }) => page.addInitScript(({ current, contextKey, favoritesKey }) => {
	sessionStorage.setItem(contextKey, 'bound');
	sessionStorage.setItem('nntune.library.session-binding.v1', JSON.stringify(['bound', current]));
	localStorage.setItem(favoritesKey, '["track"]');
	localStorage.setItem('nntune.library.recent-finds.v1.bound', '["Scoped query"]');
}, { current, contextKey, favoritesKey }));

for (const status of [503, 200]) test(`recent searches withholds queries after verifier response ${status} and keeps Undo scoped`, async ({ page }) => {
	const key = 'nntune.library.recent-finds.v1.bound';
	await page.route('**/v1/me/history', (route) => route.fulfill({ json: { items: [] } }));
	await page.route('**/api/library', (route) => route.fulfill({ headers: { 'x-nntune-session-binding': current }, json: [] }));
	await page.route(verifier, (route) => route.fulfill({ json: { session_binding: current } }));
	await page.route(verifier, (route) => route.fulfill({ status, json: { session_binding: 'E'.repeat(43) } }), { times: 1 });
	await page.goto('/library/recent');
	const searches = page.getByRole('region', { name: 'Recent searches' });
	const retry = searches.getByRole('button', { name: 'Retry recent searches' });
	await expect(retry).toBeVisible();
	await expect(searches.getByRole('link', { name: 'Scoped query' })).toHaveCount(0);
	await retry.click();
	await expect(searches.getByRole('link', { name: 'Scoped query' })).toBeVisible();
	await searches.getByRole('button', { name: 'Clear recent searches' }).click();
	const stored = () => page.evaluate((key) => localStorage.getItem(key), key);
	expect(await stored()).toBe('[]');
	await page.getByRole('link', { name: 'Back to Your Library' }).click();
	await expect(page).toHaveURL(/\/library$/);
	await page.getByRole('button', { name: 'Undo' }).click();
	expect(await stored()).toBe('["Scoped query"]');
});

test('a verifier outage allows Retry; replacement retires the player and keeps device data', async ({ page }) => {
	let binding = current, failNext = false;
	await page.route('**/api/library', (r) => r.fulfill({ headers: { 'x-nntune-session-binding': binding },
		json: [{ id: 'track', title: 'Scoped track', streamUrl: '/api/demo/audio' }] }));
	await page.route(verifier, (r) => {
		const status = failNext ? 503 : 200;
		failNext = false;
		return r.fulfill({ status, json: { session_binding: binding } });
	});
	await page.route('**/v1/me/likes', (r) => r.fulfill({ json: { session_binding: binding, items: [] } }));
	await page.goto('/library/tracks');
	const retry = page.getByRole('button', { name: 'Retry', exact: true });
	await page.getByRole('button', { name: 'Play New on NNTune' }).click();
	const time = () => page.getByTestId('audio-player').evaluate((el: HTMLAudioElement) => el.currentTime);
	await expect.poll(time).toBeGreaterThan(0);
	await openQueue(page);
	failNext = true;
	await pageAction(page, 'Refresh');
	await expect(retry).toBeVisible();
	await expect(page.getByTestId('library-item')).toHaveCount(0);
	await retry.click();
	// The heart appears once the account reads settle, so the next outage hits the next page.
	await expect(page.getByRole('button', { name: 'Like Scoped track', exact: true })).toBeVisible();

	failNext = true;
	await page.getByTestId('shell-rail').getByRole('link', { name: /^Liked Songs/ }).click();
	const again = page.getByRole('main').getByRole('button', { name: 'Try again', exact: true });
	await expect(again).toBeVisible();
	const before = await time();
	await expect.poll(time).toBeGreaterThan(before);
	await again.click();
	await expect(page.getByText('Songs you like will appear here')).toBeVisible();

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
	// A replaced session found here is not a sign-out: nothing is broadcast and device data stays.
	expect(await page.evaluate((key) => [localStorage.getItem(key), document.body.dataset.authBroadcast], favoritesKey))
		.toEqual(['["track"]', undefined]);
});

test('a verifier outage offers Retry on Home', async ({ page }) => {
	const fail = Promise.withResolvers<void>();
	await page.route('**/api/library', (r) => r.fulfill({ headers: { 'x-nntune-session-binding': current },
		json: [{ id: 'track', title: 'Scoped track' }] }));
	await page.route(verifier, (r) => r.fulfill({ json: { session_binding: current } }));
	await page.route(verifier, (r) => fail.promise.then(() => r.fulfill({ status: 503, json: {} })), { times: 1 });
	const checking = page.waitForRequest(verifier);
	await page.goto('/home');
	const row = page.getByText('Scoped track', { exact: true });
	const gatedRegion = page.getByRole('region', { name: 'Recent searches' });
	await checking;
	await expect(row.or(gatedRegion)).toHaveCount(0);
	fail.resolve();
	await expect(page.getByRole('alert')).toContainText('Could not verify your library session');
	await expect(row.or(gatedRegion)).toHaveCount(0);
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	const discovery = page.getByRole('region', { name: 'Discover your library' });
	await expect(discovery.getByRole('link', { name: 'Scoped track', exact: true })).toBeVisible();
	await expect(gatedRegion.getByRole('link', { name: 'Scoped query' })).toBeVisible();
});
