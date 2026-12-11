import { expect, test, type Browser, type Page } from '@playwright/test';

const SEED = 7;
const CATALOGUE_TITLES = ['Demo track', 'Second Signal', 'Third Light'];

async function openPlayer(page: Page, seed: number = SEED): Promise<void> {
	// Hold media pending: fulfilling garbage bytes would fire a native error event on the real element.
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		const control = { playCalls: 0 };
		Object.assign(window, { __radio: control });
		HTMLMediaElement.prototype.play = function () {
			control.playCalls += 1;
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto(`/demo/player?radio-seed=${seed}`);
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function playCalls(page: Page): Promise<number> {
	return page.evaluate(
		() => (window as unknown as { __radio: { playCalls: number } }).__radio.playCalls
	);
}

async function naturalEnd(page: Page): Promise<void> {
	await page.getByTestId('demo-audio').evaluate((el) => {
		// Browser end-of-media steps set both flags, then fire pause before ended.
		Object.defineProperty(el, 'paused', { value: true, configurable: true });
		Object.defineProperty(el, 'ended', { value: true, configurable: true });
		el.dispatchEvent(new Event('pause'));
		el.dispatchEvent(new Event('ended'));
	});
}

async function pauseOnly(page: Page): Promise<void> {
	await page.getByTestId('demo-audio').evaluate((el) => {
		Object.defineProperty(el, 'paused', { value: true, configurable: true });
		Object.defineProperty(el, 'ended', { value: false, configurable: true });
		el.dispatchEvent(new Event('pause'));
	});
}

async function nowPlayingText(page: Page): Promise<string> {
	return (await page.getByTestId('now-playing').textContent()) ?? '';
}

function whichCatalogueTitle(text: string): string {
	const found = CATALOGUE_TITLES.filter((title) => text.includes(title));
	expect(found, `now-playing names a catalogue track, got: ${text}`).toHaveLength(1);
	return found[0]!;
}

async function playQueueToLastTrack(page: Page): Promise<void> {
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await naturalEnd(page);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await naturalEnd(page);
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
}

async function playThroughToRadio(page: Page): Promise<string> {
	await playQueueToLastTrack(page);
	await naturalEnd(page);
	const badge = page.getByTestId('radio-badge');
	await expect(badge).toContainText('Radio');
	return whichCatalogueTitle(await nowPlayingText(page));
}

async function collectRadioOrder(page: Page, count: number): Promise<string[]> {
	const order: string[] = [whichCatalogueTitle(await nowPlayingText(page))];
	for (let i = 1; i < count; i += 1) {
		await naturalEnd(page);
		await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
		await expect(page.getByTestId('radio-badge')).toContainText('Radio');
		order.push(whichCatalogueTitle(await nowPlayingText(page)));
	}
	return order;
}

async function radioOrderInFreshContext(browser: Browser, seed: number): Promise<string[]> {
	const context = await browser.newContext();
	try {
		const page = await context.newPage();
		await openPlayer(page, seed);
		await playThroughToRadio(page);
		return await collectRadioOrder(page, CATALOGUE_TITLES.length);
	} finally {
		await context.close();
	}
}

test('natural end of the queue starts radio with an announced Radio badge', async ({
	page
}) => {
	await openPlayer(page);
	await playQueueToLastTrack(page);

	await naturalEnd(page);

	const badge = page.getByTestId('radio-badge');
	await expect(badge).toBeVisible();
	await expect(badge).toContainText('Radio');
	await expect(badge).toHaveAttribute('role', 'status');
	whichCatalogueTitle(await nowPlayingText(page));
	await expect(page.getByTestId('player-status')).not.toContainText('ended');
	const stop = page.getByTestId('radio-stop');
	await expect(stop).toBeVisible();
	await expect(stop).toBeEnabled();
});

test('radio stop returns to idle and stays stopped', async ({ page }) => {
	await openPlayer(page);
	await playThroughToRadio(page);

	await page.getByTestId('radio-stop').focus();
	await page.keyboard.press('Enter');

	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('player-status')).toHaveText('Status: ended');

	const callsBefore = await playCalls(page);
	await naturalEnd(page);
	await page.waitForTimeout(500);
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('player-status')).toHaveText('Status: ended');
	await expect.poll(() => playCalls(page)).toBe(callsBefore);
});

async function expectRadioTrack(page: Page, title: string, callsBefore: number): Promise<void> {
	await expect(page.getByTestId('radio-badge')).toBeVisible();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page.getByTestId('now-playing')).toContainText(title);
	await expect.poll(() => playCalls(page)).toBe(callsBefore + 1);
}

test('natural radio rollover stays playing and uses the seed+1 permutation', async ({
	page,
	browser
}) => {
	const nextPass = await radioOrderInFreshContext(browser, SEED + 1);
	await openPlayer(page);
	await playThroughToRadio(page);
	const firstPass = await collectRadioOrder(page, CATALOGUE_TITLES.length);
	expect(nextPass).not.toEqual(firstPass);
	expect([...nextPass].sort()).toEqual([...CATALOGUE_TITLES].sort());

	for (const title of nextPass) {
		const callsBefore = await playCalls(page);
		await naturalEnd(page);
		await expectRadioTrack(page, title, callsBefore);
	}
	expect(
		await page.getByTestId('queue-item').evaluateAll((items) =>
			items.map((item) => item.getAttribute('data-track-id'))
		)
	).toEqual(['demo-track', 'second-signal', 'third-light']);
});

test('Previous exits radio to the preceding queued track', async ({ page }) => {
	await openPlayer(page);
	await playThroughToRadio(page);

	await page.getByTestId('player-prev').click();

	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await naturalEnd(page);
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
});

test('clear exits radio to empty and stray ends cannot restart playback', async ({ page }) => {
	await openPlayer(page);
	await playThroughToRadio(page);

	await page.getByTestId('queue-clear').click();

	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	await expect(page.getByTestId('now-playing')).toContainText('Queue is empty');
	await expect(page.getByTestId('player-status')).toHaveText('Status: empty');
	const callsBefore = await playCalls(page);
	await naturalEnd(page);
	await page.waitForTimeout(500);
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('queue-item')).toHaveCount(0);
	await expect(page.getByTestId('player-status')).toHaveText('Status: empty');
	await expect(page.getByTestId('now-playing')).toContainText('Queue is empty');
	await expect.poll(() => playCalls(page)).toBe(callsBefore);
});

test('pause never starts radio, even on the last track', async ({ page }) => {
	await openPlayer(page);
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');

	await pauseOnly(page);
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	let callsBefore = await playCalls(page);
	await page.waitForTimeout(500);
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
	await expect.poll(() => playCalls(page)).toBe(callsBefore);

	await page.getByTestId('queue-select-third-light').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await pauseOnly(page);
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	callsBefore = await playCalls(page);
	await page.waitForTimeout(500);
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await expect.poll(() => playCalls(page)).toBe(callsBefore);

	await page.getByTestId('demo-audio').evaluate((el) => el.dispatchEvent(new Event('ended')));
	await expect(page.getByTestId('player-status')).toHaveText('Status: paused');
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await expect.poll(() => playCalls(page)).toBe(callsBefore);
});
