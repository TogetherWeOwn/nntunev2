import { expect, test, type Page } from '@playwright/test';
const RECENT_KEY = 'nntune:demo-recently-played:v1';
const MAX_SERIALIZED_CHARS = 65_536;

async function openPlayer(page: Page, url = '/demo/player'): Promise<void> {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		HTMLMediaElement.prototype.play = function () {
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto(url);
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
}

async function currentTime(page: Page): Promise<number> {
	return page.getByTestId('demo-audio').evaluate((el: HTMLAudioElement) => el.currentTime);
}

async function prototypeIntact(page: Page): Promise<boolean> {
	return page.evaluate(() => {
		if (Object.getPrototypeOf({}) !== Object.prototype) return false;
		if (typeof ({} as Record<string, unknown>)['toString'] !== 'function') return false;
		if ('polluted' in {}) return false;
		return true;
	});
}

/** Valid history array over the serialized cap, demo ids first. */
function oversizedRecentRaw(): string {
	const entries = [
		{ trackId: 'demo-track', playedAt: 3000 },
		{ trackId: 'second-signal', playedAt: 2999 },
		{ trackId: 'third-light', playedAt: 2998 },
		...Array.from({ length: 4997 }, (_, i) => ({ trackId: `pad-${i}`, playedAt: i }))
	];
	const raw = JSON.stringify(entries);
	if (raw.length <= MAX_SERIALIZED_CHARS) throw new Error('recent fixture is not oversized');
	return raw;
}

test('LSB-B-03 blocked storage getter plus oversized history still mounts cleanly', async ({
	page
}) => {
	const raw = oversizedRecentRaw();
	expect(raw.length).toBeGreaterThan(MAX_SERIALIZED_CHARS);
	const backendCalls: string[] = [];
	page.on('request', (request) => {
		if (['fetch', 'xhr'].includes(request.resourceType()) || request.method() !== 'GET') {
			backendCalls.push(`${request.method()} ${request.url()}`);
		}
	});
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(
		({ key, value }) => {
			sessionStorage.setItem(key, value);
			Object.defineProperty(window, 'localStorage', {
				configurable: true,
				get() {
					throw new DOMException('Storage access blocked', 'SecurityError');
				}
			});
			HTMLMediaElement.prototype.play = function () {
				return Promise.resolve();
			};
			HTMLMediaElement.prototype.pause = function () {};
		},
		{ key: RECENT_KEY, value: raw }
	);

	await page.goto('/demo/player?track=second-signal&t=90');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	await expect(page.getByTestId('now-playing')).toContainText('Second Signal');
	await expect.poll(() => currentTime(page)).toBe(90);

	await expect(page.getByTestId('recently-played-empty')).toBeVisible();
	await expect(page.getByTestId('recent-item')).toHaveCount(0);

	await page.waitForTimeout(250);
	expect(backendCalls).toEqual([]);
	expect(await prototypeIntact(page)).toBe(true);
});

test('LSB-B-04 hostile resume keys leave ordinary resume, speed and prototypes intact', async ({
	page
}) => {
	await page.route('**/api/demo/audio**', () => {});
	await page.addInitScript(() => {
		localStorage.setItem(
			'nntune:resume:v1',
			'{"demo-track":22,"__proto__":42.5,"toString":"x","constructor":-5,"hasOwnProperty":null}'
		);
		HTMLMediaElement.prototype.play = function () {
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {};
	});
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);

	// Ordinary per-track resume restores alongside the hostile siblings.
	await expect.poll(() => currentTime(page)).toBe(22);

	// Speed comforts keep working and prototypes are untouched.
	await page.getByTestId('playback-speed').selectOption('1.5');
	await expect(page.getByTestId('playback-speed')).toHaveValue('1.5');
	expect(await prototypeIntact(page)).toBe(true);
});
