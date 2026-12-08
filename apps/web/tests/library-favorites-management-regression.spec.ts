import { expect, test, type Page } from '@playwright/test';
import { pageAction } from './helpers/library-page.js';

// Builder-owned review regressions; the paired acceptance bank stays unchanged.
const ITEMS = [
	{ id: 'focus-alpha', title: 'Alpha Song' },
	{ id: 'focus-bravo', title: 'Bravo Song' },
	{ id: 'focus-charlie', title: 'Charlie Song' }
];
const KEY = 'nntune.library.favorites.v1.focus-account';
const libraryStartupRequests = ['GET /library/tracks/__data.json', 'GET /api/library'];
const libraryRow = (page: Page, id: string) => page.locator(`[data-testid="library-item"][data-id="${id}"]`);
const shelfUnstar = (page: Page, id: string) => page.locator(`[data-testid="favorite-item"][data-id="${id}"]`).getByRole('button', { name: /^Unstar / });
const view = (page: Page) => page.getByRole('combobox', { name: 'Show', exact: true });

async function setup(page: Page, initial = ITEMS.map((item) => item.id)) {
	const requests: string[] = [];
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(error.message));
	page.on('request', (request) => {
		if (['fetch', 'xhr', 'media'].includes(request.resourceType()) || request.method() !== 'GET') {
			requests.push(`${request.method()} ${new URL(request.url()).pathname}`);
		}
	});
	await page.context().route('**/*', (route) => {
		const url = new URL(route.request().url());
		if (!['localhost', '127.0.0.1', '[::1]'].includes(url.hostname)) return route.abort('blockedbyclient');
		if (url.pathname.startsWith('/api/') || url.pathname.startsWith('/v1/')) {
			return route.fulfill({ status: 404, json: { error: 'unmocked endpoint' } });
		}
		return route.continue();
	});
	await page.addInitScript(({ key, initial }) => {
		sessionStorage.setItem('nntune.library.auth-context.v1', 'focus-account');
		localStorage.setItem(key, JSON.stringify(initial));
	}, { key: KEY, initial });
	const reply: { status: number; items: typeof ITEMS; hold?: Promise<void> } = { status: 200, items: ITEMS };
	await page.route('**/api/library', async (route) => {
		if (reply.hold) await reply.hold;
		await route.fulfill({ status: reply.status, json: reply.items });
	});
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(3);
	for (const item of ITEMS) await libraryRow(page, item.id).getByRole('button', { name: item.title, exact: true }).click();
	await page.getByTestId('player-next').click();
	return { reply, requests, errors };
}

async function queueState(page: Page) {
	return page.evaluate(() => ({
		rows: [...document.querySelectorAll('[data-testid="queue-item"]')].map((node) => ({
			id: node.getAttribute('data-track-id'), current: node.getAttribute('aria-current')
		})),
		now: document.querySelector('[data-testid="now-playing"]')?.textContent,
		nextDisabled: document.querySelector('[data-testid="player-next"]')?.hasAttribute('disabled'),
		media: [...document.querySelectorAll('audio, video')].map((node) => ({
			src: (node as HTMLMediaElement).currentSrc, paused: (node as HTMLMediaElement).paused
		}))
	}));
}

test('[FM-R05] keyboard zero-match reset focuses the persistent selector and preserves hidden favorites', async ({ page }) => {
	const h = await setup(page, ['hidden-library-id']);
	const before = await queueState(page);
	await view(page).selectOption('favorites');
	await expect(page.getByTestId('library-item')).toHaveCount(0);
	await page.getByRole('button', { name: 'Show all tracks', exact: true }).focus();
	await page.keyboard.press('Space');
	await expect(page.getByTestId('library-item')).toHaveCount(3);
	await expect(view(page)).toBeFocused();
	expect(await page.evaluate((key) => JSON.parse(localStorage.getItem(key) ?? '[]'), KEY)).toEqual(['hidden-library-id']);
	expect(await queueState(page)).toEqual(before);
	expect(h.requests).toEqual(libraryStartupRequests);
	expect(h.errors).toEqual([]);
});

test('[FM-R02] held background refresh exposes loading, suspends all four queue statuses, and restores roles', async ({ page }) => {
	const h = await setup(page);
	const before = await queueState(page);
	const regions = page.locator('[data-testid="now-playing"], [data-testid="queue-announcement"], [data-testid="queue-filter-count"], button:has-text("Shuffle upcoming") + p');
	await expect(regions).toHaveCount(4);
	for (const region of await regions.all()) await expect(region).toHaveAttribute('role', 'status');
	await view(page).selectOption('favorites');
	await view(page).focus();
	let release!: () => void;
	h.reply.hold = new Promise<void>((resolve) => { release = resolve; });
	h.reply.items = ITEMS.map((item) => ({ ...item, title: `${item.title} refreshed` }));
	try {
		await page.getByRole('button', { name: 'Refresh', exact: true }).evaluate((node: HTMLButtonElement) => node.click());
		await expect(page.getByRole('status', { name: '', exact: true }).filter({ hasText: 'Loading your library…' })).toBeVisible();
		await expect(page.locator('main').getByRole('status')).toHaveCount(1);
		await expect(page.getByTestId('library-item')).toHaveCount(3);
		await expect(page.getByTestId('queue-item')).toHaveCount(3);
		await expect(page.getByTestId('usage-meter')).toBeVisible();
		for (const region of await regions.all()) {
			await expect(region).not.toHaveAttribute('role', 'status');
			await expect(region).not.toHaveAttribute('aria-live', 'polite');
		}
		await expect(view(page)).toBeFocused();
		expect(await queueState(page)).toEqual(before);
	} finally {
		release();
	}
	await expect(libraryRow(page, 'focus-alpha')).toContainText('Alpha Song refreshed');
	await expect(page.getByText('Loading your library…', { exact: true })).toBeHidden();
	for (const region of await regions.all()) await expect(region).toHaveAttribute('role', 'status');
	await expect(page.locator('button:has-text("Shuffle upcoming") + p')).toHaveAttribute('aria-live', 'polite');
	await expect(view(page)).toBeFocused();
	expect(await queueState(page)).toEqual(before);
	expect(h.requests).toEqual([...libraryStartupRequests, 'GET /api/library']);
	expect(h.errors).toEqual([]);
});

test('[FM-R03] access refusal clears pending confirmation, old feedback and favorites-only view before retry', async ({ page }) => {
	const h = await setup(page);
	await shelfUnstar(page, 'focus-alpha').click();
	await expect(page.getByTestId('favorites-section').getByRole('status')).toContainText('Removed Alpha Song');
	await view(page).selectOption('favorites');
	await page.getByRole('button', { name: 'Clear local favorites', exact: true }).click();
	await expect(page.getByRole('button', { name: 'Cancel', exact: true })).toBeVisible();
	h.reply.status = 401;
	await pageAction(page, 'Refresh');
	await expect(page.getByRole('alert')).toBeVisible();
	h.reply.status = 200;
	await page.getByRole('button', { name: 'Retry', exact: true }).click();
	await expect(page.getByTestId('library-item')).toHaveCount(3);
	await expect(view(page)).toHaveValue('all');
	await expect(page.getByRole('button', { name: 'Cancel', exact: true })).toBeHidden();
	await expect(page.getByTestId('favorites-section').getByRole('status')).toHaveCount(0);
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	expect(h.requests).toEqual([...libraryStartupRequests, 'GET /api/library', 'GET /api/library']);
	expect(h.errors).toEqual([]);
});
