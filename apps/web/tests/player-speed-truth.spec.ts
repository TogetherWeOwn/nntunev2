import { expect, test, type Page } from '@playwright/test';

const SPEED_KEY = 'nntune:playback-speed:v1';

async function openPlayer(
	page: Page,
	options: { seedSpeed?: string; blockStorage?: boolean } = {}
) {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(
		({ seed, block }: { seed: string | null; block: boolean }) => {
			if (block) {
				Object.defineProperty(window, 'localStorage', {
					configurable: true,
					get() {
						throw new DOMException('Storage access blocked', 'SecurityError');
					}
				});
			} else {
				if (seed !== null) localStorage.setItem('nntune:playback-speed:v1', seed);
				localStorage.removeItem('nntune:resume:v1');
			}
			try {
				sessionStorage.removeItem('nntune:demo-queue:v1');
			} catch {
				// A fresh context starts empty; nothing to clear.
			}
			HTMLMediaElement.prototype.play = function () {
				return new Promise<void>(() => {});
			};
			HTMLMediaElement.prototype.pause = function () {};
		},
		{ seed: options.seedSpeed ?? null, block: options.blockStorage ?? false }
	);
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function playbackRate(page: Page) {
	return page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => el.playbackRate);
}

async function storedSpeed(page: Page) {
	return page.evaluate((key: string) => localStorage.getItem(key), SPEED_KEY);
}

async function selectedSpeedValue(page: Page) {
	return page.getByTestId('playback-speed').evaluate((el: HTMLSelectElement) => el.value);
}

async function selectedSpeedText(page: Page) {
	return page
		.getByTestId('playback-speed')
		.evaluate((el: HTMLSelectElement) => el.selectedOptions[0]?.textContent ?? '');
}

async function speedOptionValues(page: Page) {
	return page
		.getByTestId('playback-speed')
		.evaluate((el: HTMLSelectElement) => Array.from(el.options).map((option) => option.value));
}

async function playerStatus(page: Page) {
	return (await page.getByTestId('player-status').textContent()) ?? '';
}

async function currentTime(page: Page) {
	return page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => el.currentTime);
}

async function nativeRateChange(page: Page, rate: number) {
	await page
		.getByTestId('demo-audio')
		.evaluate((el: HTMLAudioElement, next: number) => {
			el.playbackRate = next;
			el.dispatchEvent(new Event('ratechange'));
		}, rate);
}

async function countRateWrites(page: Page) {
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		const holder = el as HTMLAudioElement & { __rateWrites?: number };
		holder.__rateWrites = 0;
		let backing = el.playbackRate;
		Object.defineProperty(el, 'playbackRate', {
			configurable: true,
			get: () => backing,
			set: (value: number) => {
				holder.__rateWrites = (holder.__rateWrites ?? 0) + 1;
				backing = value;
			}
		});
	});
	return () =>
		page
			.getByTestId('demo-audio')
			.evaluate((el: HTMLAudioElement & { __rateWrites?: number }) => el.__rateWrites ?? -1);
}

async function rejectRateWrites(page: Page) {
	await page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => {
		const frozen = el.playbackRate;
		Object.defineProperty(el, 'playbackRate', {
			configurable: true,
			get: () => frozen,
			set: (_value: number) => {
				// The request is rejected: the actual rate never moves.
			}
		});
	});
}

test('[RATETRUTH-B01] restored 1.3 shows a truthful selection and applies to audio', async ({
	page
}) => {
	await openPlayer(page, { seedSpeed: '1.3' });
	const speed = page.getByTestId('playback-speed');
	await expect(speed).toBeVisible();

	const options = await speedOptionValues(page);
	for (const preset of ['0.5', '1', '1.5', '2']) expect(options).toContain(preset);

	await expect(speed).toHaveValue('1.3');
	expect(await selectedSpeedText(page)).toContain('1.3');
	expect(await selectedSpeedValue(page)).not.toBe('');
	await expect.poll(() => playbackRate(page)).toBe(1.3);
	expect(await storedSpeed(page)).toBe('1.3');

	await page.reload();
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect(page.getByTestId('playback-speed')).toHaveValue('1.3');
	await expect.poll(() => playbackRate(page)).toBe(1.3);
	expect(await storedSpeed(page)).toBe('1.3');
});

test('[RATETRUTH-B02] native ratechange reconciles control and storage without bouncing back', async ({
	page
}) => {
	await openPlayer(page);
	const statusBefore = await playerStatus(page);
	const timeBefore = await currentTime(page);

	await page
		.getByTestId('demo-audio')
		.evaluate((el: HTMLAudioElement) => void (el.playbackRate = 1.3));
	const readWrites = await countRateWrites(page);
	await page
		.getByTestId('demo-audio')
		.evaluate((el: HTMLAudioElement) => void el.dispatchEvent(new Event('ratechange')));

	await page.waitForTimeout(300);
	expect(await readWrites()).toBe(0);

	await expect(page.getByTestId('playback-speed')).toHaveValue('1.3');
	expect(await selectedSpeedText(page)).toContain('1.3');
	expect(await storedSpeed(page)).toBe('1.3');
	await expect.poll(() => playbackRate(page)).toBe(1.3);

	expect(await playerStatus(page)).toBe(statusBefore);
	expect(await currentTime(page)).toBe(timeBefore);
	expect(await playerStatus(page)).not.toContain('playing');
});

test('[RATETRUTH-B04] a media-rejected speed request keeps the last accepted rate everywhere', async ({
	page
}) => {
	const pageerrors: Error[] = [];
	page.on('pageerror', (error) => pageerrors.push(error));
	await openPlayer(page);
	const statusBefore = await playerStatus(page);
	expect(await selectedSpeedValue(page)).toBe('1');
	await rejectRateWrites(page);

	await page.getByTestId('playback-speed').selectOption('1.5');
	await page.waitForTimeout(200);

	await expect.poll(() => playbackRate(page)).toBe(1);
	expect(await selectedSpeedValue(page)).toBe('1');
	expect(await selectedSpeedText(page)).toContain('1x');
	expect(await storedSpeed(page)).not.toBe('1.5');
	expect(pageerrors).toHaveLength(0);

	expect(await playerStatus(page)).toBe(statusBefore);
	expect(await currentTime(page)).toBe(0);
});

test('[RATETRUTH-B08] blocked storage still reconciles a native change in memory', async ({
	page
}) => {
	const pageerrors: Error[] = [];
	page.on('pageerror', (error) => pageerrors.push(error));
	await openPlayer(page, { blockStorage: true });

	await nativeRateChange(page, 1.3);
	await page.waitForTimeout(200);
	await expect.poll(() => playbackRate(page)).toBe(1.3);
	await expect(page.getByTestId('playback-speed')).toHaveValue('1.3');
	expect(await selectedSpeedText(page)).toContain('1.3');
	expect(pageerrors).toHaveLength(0);
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
});

test('[RATETRUTH-B09] preset speed applies to audio and survives reload', async ({ page }) => {
	await openPlayer(page);
	const speed = page.getByTestId('playback-speed');
	await speed.selectOption('1.5');
	await expect.poll(() => playbackRate(page)).toBe(1.5);
	expect(await storedSpeed(page)).toBe('1.5');
	await expect(speed).toHaveValue('1.5');

	await page.reload();
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect(page.getByTestId('playback-speed')).toHaveValue('1.5');
	await expect.poll(() => playbackRate(page)).toBe(1.5);
});
