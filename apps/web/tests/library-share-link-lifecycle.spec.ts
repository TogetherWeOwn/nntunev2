import { expect, test, type Page } from '@playwright/test';

// Supplemental regression coverage; the independently authored acceptance bank
// stays unchanged. All library and media inputs are synthetic and local.
const ITEMS = [
	{ id: 'coral', title: 'Coral Night', streamUrl: '/test-audio/coral' },
	{ id: 'pine', title: 'Pine Morning', streamUrl: '/test-audio/pine' }
];

async function openLink(page: Page, { waitForMetadata = false } = {}) {
	await page.route('**/api/library', (route) => route.fulfill({ json: ITEMS }));
	await page.route('**/test-audio/**', () => {});
	await page.addInitScript((waitForMetadata) => {
		const time = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, 'currentTime')!;
		Object.defineProperty(HTMLMediaElement.prototype, 'currentTime', {
			configurable: true,
			get: time.get,
			set(value: number) {
				this.dataset.seekAttempts = String(Number(this.dataset.seekAttempts ?? 0) + 1);
				if (waitForMetadata && this.dataset.seekReady !== 'yes') {
					throw new DOMException('Metadata not ready', 'InvalidStateError');
				}
				time.set!.call(this, value);
			}
		});
		Object.defineProperty(HTMLMediaElement.prototype, 'duration', {
			configurable: true,
			get: () => NaN
		});
		HTMLMediaElement.prototype.play = function () {
			this.dataset.playCalls = String(Number(this.dataset.playCalls ?? 0) + 1);
			return Promise.resolve();
		};
	}, waitForMetadata);
	await page.goto('/library?track=coral&t=90');
	await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
	await expect(page.getByTestId('audio-player')).toHaveCount(1);
	await expect(page.locator('[data-testid="queue-item"][aria-current="true"]')).toHaveAttribute(
		'data-track-id',
		'coral'
	);
	// Ensure the initial post-mount attempt happened before dispatching events.
	await expect
		.poll(() => page.getByTestId('audio-player').getAttribute('data-seek-attempts'))
		.not.toBeNull();
}

function audioTime(page: Page) {
	return page.getByTestId('audio-player').evaluate((element: HTMLAudioElement) => element.currentTime);
}

async function expectNoAutoplay(page: Page) {
	await expect(page.getByTestId('audio-player')).toHaveJSProperty('paused', true);
	expect(await page.getByTestId('audio-player').getAttribute('data-play-calls')).toBeNull();
}

test('loadedmetadata retries a refused initial seek on the matching source without autoplay', async ({
	page
}) => {
	await openLink(page, { waitForMetadata: true });
	expect(await audioTime(page)).toBe(0);
	await page.getByTestId('audio-player').evaluate((element: HTMLAudioElement) => {
		element.dataset.seekReady = 'yes';
		Object.defineProperty(element, 'duration', { configurable: true, value: 60 });
		element.dispatchEvent(new Event('loadedmetadata'));
	});
	await expect.poll(() => audioTime(page)).toBe(60);
	await expectNoAutoplay(page);
});

test('durationchange clamps an already applied unknown-duration seek once', async ({ page }) => {
	await openLink(page);
	await expect.poll(() => audioTime(page)).toBe(90);
	await page.getByTestId('audio-player').evaluate((element: HTMLAudioElement) => {
		Object.defineProperty(element, 'duration', { configurable: true, value: 60 });
		element.dispatchEvent(new Event('durationchange'));
	});
	await expect.poll(() => audioTime(page)).toBe(60);
	// A completed pending seek must not replay on later duration events.
	await page.getByTestId('audio-player').evaluate((element: HTMLAudioElement) => {
		element.currentTime = 12;
		element.dispatchEvent(new Event('durationchange'));
	});
	expect(await audioTime(page)).toBe(12);
	await expectNoAutoplay(page);
});

for (const event of ['loadedmetadata', 'durationchange']) {
	test(`listener seeking wins over a pending late clamp on ${event}`, async ({ page }) => {
		await openLink(page);
		await expect.poll(() => audioTime(page)).toBe(90);
		await page.getByTestId('audio-player').evaluate((element: HTMLAudioElement) => {
			element.currentTime = 10;
			element.dispatchEvent(new Event('seeking'));
		});
		expect(await audioTime(page)).toBe(10);
		await page.getByTestId('audio-player').evaluate((element: HTMLAudioElement, event) => {
			Object.defineProperty(element, 'duration', { configurable: true, value: 60 });
			element.dispatchEvent(new Event(event));
		}, event);
		expect(await audioTime(page)).toBe(10);
		await expectNoAutoplay(page);
	});
}
