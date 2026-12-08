import { expect, test, type Locator, type Page } from '@playwright/test';

/**
 * Queue announcement hygiene on /library (QUEUE-MANAGE follow-up).
 *
 * The `queue-announcement` live region is host-owned page state. A move
 * sets the position text; remove and clear replace it with their own
 * concise outcome; every other queue edit clears it. Otherwise the
 * previous "moved to N of M" text goes stale (positions may no longer
 * exist) and a track title can linger across queue clears.
 *
 * Harness note (same as the neighbouring library specs): `/library` is
 * client-fetched (`ssr = false`), so the click-driven contract is pinned
 * here with a route-mocked `/api/library`.
 */

const ITEMS = [
	{ id: 'row-zulu', title: 'Zulu Song', artist: 'Queue Artist' },
	{ id: 'row-alpha', title: 'Alpha Song' },
	{ id: 'row-mike', title: 'Mike Song', artist: 'Queue Artist' }
];

const PLAYABLE_ITEMS = ITEMS.map((item) => item.id === 'row-mike'
	? { ...item, streamUrl: '/test-audio/account' }
	: item);

async function probeDecoder(page: Page) {
	await expect(page.getByTestId('mini-player')).toContainText('Mike Song');
	const audio = await page.getByTestId('audio-player').elementHandle();
	await audio!.evaluate((element) => {
		Object.defineProperties(element, {
			paused: { get: () => false },
			pause: { value() {
				const count = Number(element.getAttribute('data-pauses') ?? 0);
				element.setAttribute('data-pauses', String(count + 1));
				element.setAttribute('data-paused-while-mounted', String(element.isConnected));
			} }
		});
	});
	return async () => {
		await expect(page.getByTestId('audio-player')).toHaveCount(0);
		await expect(page.getByTestId('mini-player')).toHaveCount(0);
		expect(await audio!.getAttribute('data-pauses')).toBe('1');
		expect(await audio!.getAttribute('data-paused-while-mounted')).toBe('true');
		await audio!.dispose();
	};
}

async function seedLibrary(
	page: Page,
	payload: { current: unknown } = { current: ITEMS }
): Promise<void> {
	await page.route('**/api/library', (route) =>
		route.fulfill({
			status: 200,
			contentType: 'application/json',
			body: JSON.stringify(payload.current)
		})
	);
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
}

function row(page: Page, id: string): Locator {
	return page.locator(`[data-testid="library-item"][data-id="${id}"]`);
}

function queueItem(page: Page, id: string): Locator {
	return page.locator(
		`[data-testid="queue-item"][data-track-id="${id}"], [data-testid="queue-item"][data-id="${id}"]`
	);
}

function rowButton(page: Page, trackId: string, name: string): Locator {
	return queueItem(page, trackId).getByRole('button', { name, exact: true });
}

async function queueOrder(page: Page): Promise<(string | null)[]> {
	return page
		.getByTestId('queue-item')
		.evaluateAll((items) =>
			items.map((item) => item.getAttribute('data-track-id') ?? item.getAttribute('data-id'))
		);
}

/** Fill the queue in gesture order: mike, zulu, alpha. Current is mike. */
async function seedQueue(
	page: Page,
	payload: { current: unknown } = { current: ITEMS }
): Promise<void> {
	await seedLibrary(page, payload);
	await row(page, 'row-mike').click();
	await row(page, 'row-zulu').click();
	await row(page, 'row-alpha').click();
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect(page.getByTestId('now-playing')).toContainText('Mike Song');
}

/** Move alpha up, pinning both the reorder and the move announcement. */
async function moveAlphaUp(page: Page): Promise<Locator> {
	const moveUp = rowButton(page, 'row-alpha', 'Move Alpha Song up');
	await expect(moveUp).toBeVisible();
	await moveUp.click();
	expect(await queueOrder(page)).toEqual(['row-mike', 'row-alpha', 'row-zulu']);
	const announcement = page.getByTestId('queue-announcement');
	await expect(announcement).toContainText('Alpha Song');
	await expect(announcement).toContainText('2 of 3');
	return announcement;
}

test('storage auth transition clears a move announcement before the next session retry', async ({ page }) => {
	const payload: { current: unknown } = { current: PLAYABLE_ITEMS };
	await page.route('**/test-audio/**', (route) => route.abort());
	await seedQueue(page, payload);
	await moveAlphaUp(page);
	const decoderPurged = await probeDecoder(page);
	await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'unrelated' })));
	await expect(page.getByTestId('queue-item')).toHaveCount(3);

	const otherTab = await page.context().newPage();
	await otherTab.goto('/login');
	await otherTab.evaluate((key) => {
		window.localStorage.setItem(key, 'test-auth-transition');
		window.localStorage.removeItem(key);
	}, 'nntune.library.auth-transition.v1');
	await otherTab.close();

	await expect(page.getByRole('alert')).toContainText(/session changed/i);
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	await expect(page.getByText('Alpha Song', { exact: false })).toHaveCount(0);
	await decoderPurged();
	payload.current = [{ id: 'row-bravo', title: 'Bravo Song' }];
	await page.getByRole('button', { name: 'Retry', exact: true }).click();

	await expect(page.getByTestId('library-list')).toContainText('Bravo Song');
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	await expect(page.getByTestId('queue-announcement')).toHaveText('');
});
