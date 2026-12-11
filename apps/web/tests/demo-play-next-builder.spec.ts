import { expect, test, type Page } from '@playwright/test';

const ORDER = ['demo-track', 'second-signal', 'third-light'];
const SEED = 7;

async function openPlayer(page: Page): Promise<void> {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		HTMLMediaElement.prototype.play = function () {
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto(`/demo/player?radio-seed=${SEED}`);
	await expect(page.getByTestId('queue-item')).toHaveCount(ORDER.length);
}

async function naturalEnd(page: Page): Promise<void> {
	await page.getByTestId('demo-audio').evaluate((el) => {
		Object.defineProperty(el, 'paused', { value: true, configurable: true });
		Object.defineProperty(el, 'ended', { value: true, configurable: true });
		el.dispatchEvent(new Event('pause'));
		el.dispatchEvent(new Event('ended'));
	});
}

async function playThroughToRadio(page: Page): Promise<void> {
	await page.getByTestId('queue-select-demo-track').click();
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await naturalEnd(page);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await naturalEnd(page);
	await expect(page.getByTestId('now-playing')).toContainText('Third Light');
	await naturalEnd(page);
	await expect(page.getByTestId('radio-badge')).toContainText('Radio');
}

const order = (page: Page) =>
	page
		.getByTestId('queue-item')
		.evaluateAll((rows) => rows.map((row) => row.getAttribute('data-track-id')));
const announcement = (page: Page) =>
	page.getByTestId('queue-panel').getByTestId('queue-announcement').textContent();

test.setTimeout(20_000);

test('filtered play next uses the original queue index rather than the visible position', async ({ page }) => {
	await openPlayer(page);
	await expect.poll(() => page.evaluate(() => navigator.mediaSession.metadata?.title)).toBe('Demo track');
	const filter = page.getByRole('searchbox', { name: 'Filter queue', exact: true });
	await filter.fill('third');
	await expect.poll(() => order(page)).toEqual(['third-light']);

	const control = page.getByTestId('queue-play-next-third-light');
	await control.click();
	const region = page.getByTestId('queue-panel').getByTestId('queue-announcement');
	await expect(region).toHaveAttribute('role', 'status');
	await expect(region).toContainText('Third Light');
	await expect(region).toContainText('position 2 of 3');
	await expect(control).toBeFocused();
	await expect(filter).toHaveValue('third');
	await expect.poll(() => order(page)).toEqual(['third-light']);

	await page.getByRole('button', { name: 'Clear queue filter', exact: true }).click();
	await expect.poll(() => order(page)).toEqual(['demo-track', 'third-light', 'second-signal']);
	await expect(page.getByTestId('queue-select-demo-track')).toHaveAttribute('aria-current', 'true');
	await expect(page.getByTestId('now-playing')).toContainText('Demo track');
});

test('play next disables during radio and forced clicks change nothing', async ({ page }) => {
	await openPlayer(page);
	await playThroughToRadio(page);

	for (const id of ORDER) {
		await expect(page.getByTestId(`queue-play-next-${id}`)).toBeDisabled();
	}
	const beforeOrder = await order(page);
	const beforeAnnouncement = await announcement(page);

	// dispatchEvent bypasses the disabled actionability check, pinning the
	// handler's own radio guard rather than the attribute alone.
	await page.getByTestId('queue-play-next-demo-track').dispatchEvent('click');
	await expect(page.getByTestId('radio-badge')).toContainText('Radio');
	expect(await order(page)).toEqual(beforeOrder);
	expect(await announcement(page)).toBe(beforeAnnouncement);

	await page.getByTestId('radio-stop').click();
	await expect(page.getByTestId('radio-badge')).toHaveCount(0);
	for (const id of ORDER) {
		await expect(page.getByTestId(`queue-play-next-${id}`)).toBeEnabled();
	}
});
