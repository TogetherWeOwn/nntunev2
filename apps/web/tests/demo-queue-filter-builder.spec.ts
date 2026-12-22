import { expect, test, type Page } from '@playwright/test';

const ORDER = ['demo-track', 'second-signal', 'third-light'];
const input = (page: Page) => page.getByRole('textbox', { name: 'Filter queue', exact: true })
	.or(page.getByRole('searchbox', { name: 'Filter queue', exact: true }));
const clear = (page: Page) => page.getByRole('button', { name: 'Clear queue filter', exact: true });
const order = (page: Page) => page.getByTestId('queue-item').evaluateAll((rows) => rows.map((row) => row.getAttribute('data-track-id')));
const settle = (page: Page) => page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

test.setTimeout(20_000);
test.use({ hasTouch: true });

async function open(page: Page, baseURL: string) {
	const origin = new URL(baseURL);
	expect(['localhost', '127.0.0.1', '[::1]']).toContain(origin.hostname);
	await page.route('**/*', (route) => {
		const target = new URL(route.request().url());
		if (target.origin !== origin.origin) return route.abort();
		if (target.pathname === '/api/demo/audio') return;
		if (target.pathname.startsWith('/api/')) return route.abort();
		return route.continue();
	});
	await page.addInitScript(() => {
		HTMLMediaElement.prototype.play = function () {
			Object.defineProperty(this, 'paused', { value: false, configurable: true });
			Object.defineProperty(this, 'ended', { value: false, configurable: true });
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {
			Object.defineProperty(this, 'paused', { value: true, configurable: true });
		};
	});
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await page.getByTestId('queue-move-up-third-light').click();
	await expect.poll(() => order(page)).toEqual(['demo-track', 'third-light', 'second-signal']);
	await page.getByTestId('queue-move-down-third-light').click();
	await expect.poll(() => order(page)).toEqual(ORDER);
	await settle(page);
}

async function live(page: Page) {
	return (await page.getByRole('status').allTextContents()).join(' ').replace(/\s+/g, ' ');
}

test('filtered demo move uses the original queue index and full-queue boundaries', async ({ page, baseURL }) => {
	await open(page, baseURL!);
	await input(page).fill('third');
	await settle(page);
	await expect.poll(() => order(page)).toEqual(['third-light']);
	await expect(page.getByTestId('queue-move-down-third-light')).toBeDisabled();
	await expect(page.getByTestId('queue-move-up-third-light')).toBeEnabled();
	await page.getByTestId('queue-move-up-third-light').click();
	await expect(input(page)).toHaveValue('third');
	await expect(page.getByTestId('queue-move-down-third-light')).toBeEnabled();
	await expect.poll(() => order(page)).toEqual(['third-light']);
	expect(await live(page)).toContain('1 of 3 tracks');
	await clear(page).click();
	await expect.poll(() => order(page)).toEqual(['demo-track', 'third-light', 'second-signal']);
	await input(page).fill('demo');
	await settle(page);
	await expect.poll(() => order(page)).toEqual(['demo-track']);
	await expect(page.getByTestId('queue-move-up-demo-track')).toBeDisabled();
	await expect(page.getByTestId('queue-move-down-demo-track')).toBeEnabled();
});
