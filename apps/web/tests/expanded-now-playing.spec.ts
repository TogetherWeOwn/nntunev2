import { expect, test, type Page } from '@playwright/test';
import { libraryAudioUrl, mockLibraryAudio } from './helpers/library-test-audio.js';
import { nextButton, openQueue, visitNewSongs } from './helpers/library-page.js';

const track = {
	id: 'expanded-coral',
	title: 'Expanded Coral',
	artist: 'Fixture Artist',
	streamUrl: libraryAudioUrl('coral')
};
const nextTrack = { id: 'expanded-moss', title: 'Expanded Moss' };
const lastTrack = { id: 'expanded-stone', title: 'Expanded Stone' };

const audio = (page: Page) => page.locator('audio[data-testid="audio-player"]');
const miniLink = (page: Page) => page.getByTestId('mini-player').getByRole('link');
const desktopLink = (page: Page) => page.getByTestId('player-bar').getByRole('link', { name: 'Expand to Now Playing', exact: true });
const tab = (page: Page, name: string) =>
	page.getByTestId('shell-tabbar').getByRole('link', { name, exact: true });
const heading = (page: Page) =>
	page.getByRole('main').getByRole('heading', { name: 'Now Playing', exact: true });

async function serveLibrary(page: Page) {
	await mockLibraryAudio(page);
	await page.route('**/api/library', (route) => route.fulfill({ json: [track, nextTrack, lastTrack] }));
}

async function startPlayback(page: Page) {
	await serveLibrary(page);
	await page.goto('/library/tracks');
	await page.getByRole('button', { name: 'Play New on NNTune' }).click();
	await expect(page.getByTestId('library-now-playing')).toContainText(track.title);
	const decoder = await page.waitForSelector('audio');
	// The existing same-origin fixture serves real Range-capable PCM WAV. No
	// replacement media methods or synthetic playback events are needed.
	await expect.poll(() => decoder.evaluate((node) =>
		!node.paused && node.seekable.length > 0 && node.currentTime > 0.2)).toBe(true);
	return decoder;
}

async function expectExpanded(page: Page) {
	await expect(page).toHaveURL(/\/now-playing$/);
	await expect(heading(page)).toBeFocused();
	const media = page.getByTestId('expanded-media');
	const title = media.getByRole('heading', { name: track.title });
	const artwork = media.getByTestId('track-artwork');
	const controls = media.getByTestId('expanded-controls');
	await expect(controls.getByRole('slider', { name: 'Seek', exact: true })).toBeVisible();
	await expect(controls.getByTestId('player-play-pause')).toBeVisible();
	await expect(page.getByTestId('player-seek')).toHaveCount(1);
	await expect(title).toBeVisible();
	await expect(media.getByText(track.artist, { exact: true })).toBeVisible();
	await expect(artwork).toHaveAttribute('data-fallback', 'true');
	const [cover, text] = await Promise.all([artwork.boundingBox(), title.boundingBox()]);
	expect(cover).not.toBeNull();
	expect(text).not.toBeNull();
	expect(cover!.width).toBeCloseTo(cover!.height, 0);
	if (page.viewportSize()!.width < 800) expect(text!.y).toBeGreaterThan(cover!.y + cover!.height);
	else expect(text!.x).toBeGreaterThan(cover!.x + cover!.width);
	await expect(page.getByTestId('mini-player')).toHaveCount(0);
}

for (const width of [320, 360, 390]) {
	for (const paused of [false, true]) {
		test.describe(`${width}px ${paused ? 'paused' : 'playing'}`, () => {
			test.use({ viewport: { width, height: 844 }, hasTouch: true });

			test('mini entry, Back and Library navigation keep the same native decoder', async ({ page }) => {
				const decoder = await startPlayback(page);
				const before = await decoder.evaluate((node, paused) => {
					if (paused) node.pause();
					for (const event of ['loadstart', 'play']) {
						node.addEventListener(event, () => { node.dataset.restarted = event; });
					}
					return { position: node.currentTime, source: node.currentSrc };
				}, paused);
				let position = before.position;
				const time = () => decoder.evaluate((node) => node.currentTime);
				const expectSamePlayback = async () => {
					await expect(audio(page)).toBeVisible();
					await expect(audio(page)).toHaveAttribute('controls', '');
					await expect(page.getByTestId('library-now-playing')).toHaveText(`${track.title} — ${track.artist}`);
					await expect.poll(() => decoder.evaluate((node) => ({
						count: document.querySelectorAll('audio').length,
						sameNode: document.querySelector('audio') === node,
						source: node.currentSrc,
						paused: node.paused,
						restarted: node.dataset.restarted
					}))).toEqual({ count: 1, sameNode: true, source: before.source, paused, restarted: undefined });
					if (paused) expect(await time()).toBeCloseTo(position, 3);
					else await expect.poll(time).toBeGreaterThan(position + 0.1);
					position = await time();
				};

				// Open from Home to distinguish history Back from a hardcoded Library return.
				await tab(page, 'Home').click();
				await expect(page).toHaveURL(/\/home$/);
				await expectSamePlayback();
				const mini = miniLink(page);
				await expect(mini).toContainText(track.title);
				if (paused) await mini.press('Enter');
				else await mini.tap();
				await expectExpanded(page);
				await expectSamePlayback();

				if (paused) await page.goBack();
				else await page.getByRole('main').getByRole('button', { name: 'Back', exact: true }).click();
				await expect(page).toHaveURL(/\/home$/);
				await expect(mini).toBeFocused();
				await expectSamePlayback();

				await page.goForward();
				await expectExpanded(page);
				await expectSamePlayback();
				if (paused) {
					// The legacy native-player fallback is still wired on the expanded route.
					await page.getByTestId('library-restart').click();
					await expect.poll(time).toBeCloseTo(0, 3);
					position = 0;
				}
				await page.getByRole('main').getByRole('button', { name: 'Back', exact: true }).click();
				await tab(page, 'Your Library').click();
				await expect(page).toHaveURL(/\/library$/);
				await expect(page.getByRole('heading', { level: 1, name: 'Your Library' })).toBeVisible();
				await visitNewSongs(page);
				await expect(page).toHaveURL(/\/library\/tracks$/);
				await expect(page.getByTestId('library-now-playing')).toContainText(track.title);
				await expectSamePlayback();
			});
		});
	}
}

test('expanded shuffle reorders only upcoming tracks and repeat persists', async ({ page }) => {
	await page.addInitScript(() => { Math.random = () => 0; });
	const decoder = await startPlayback(page);
	await miniLink(page).click();
	await page.getByRole('button', { name: 'Shuffle upcoming' }).click();
	expect(await decoder.evaluate((node) => !node.paused && document.querySelector('audio') === node)).toBe(true);
	const repeat = page.getByRole('button', { name: 'Repeat', exact: true });
	const repeatMode = () => page.evaluate(() => localStorage.getItem('nntune:library-repeat:v1'));
	await repeat.click();
	await expect(repeat).toHaveAttribute('aria-pressed', 'true');
	await expect(repeat).toHaveAccessibleDescription('Entire queue');
	await expect.poll(repeatMode).toBe('queue');
	await repeat.click();
	await expect.poll(repeatMode).toBe('one');
	await repeat.click();
	await expect.poll(repeatMode).toBe('off');
	await back(page).click();
	await openQueue(page);
	await expect.poll(() => page.getByTestId('queue-item').evaluateAll((rows) =>
		rows.map((row) => row.getAttribute('data-track-id')))).toEqual([track.id, lastTrack.id, nextTrack.id]);
});

test('open lyrics revalidate and discard the previous track’s response', async ({ page }) => {
	const first = { ...track, id: '11111111-2222-4333-8444-555555555555' };
	const second = { ...nextTrack, id: '11111111-2222-4333-8444-555555555556', streamUrl: track.streamUrl };
	const url = (id: string) => `**/v1/tracks/${id}/lyrics`;
	const plain = { trackId: first.id, source: 'lrclib', synced: false, instrumental: false, lines: [], plain: 'Plain line' };
	const responses = [
		{ json: { ...plain, synced: true, lines: [{ tMs: 0, text: 'Timed line' }] } },
		{ json: plain },
		{ json: { ...plain, instrumental: true, plain: null } },
		{ status: 404, json: { error: 'lyrics_not_found' } },
		{ status: 503, json: { error: 'unavailable' } }
	];
	const delayed = Promise.withResolvers<void>();
	let requests = 0;
	let newTrackRequests = 0;
	await mockLibraryAudio(page);
	await page.clock.install();
	await page.route('**/api/library', (route) => route.fulfill({ json: [first, second] }));
	await page.route(url(first.id), async (route) => {
		const response = responses[requests++];
		if (response) return route.fulfill(response);
		await delayed.promise;
		return route.fulfill({ json: { ...plain, plain: 'Stale line' } });
	});
	await page.route(url(second.id), (route) => {
		newTrackRequests++;
		return route.fulfill({ json: { ...plain, trackId: second.id, plain: 'New track line' } });
	});
	await page.goto('/library/tracks');
	await page.getByRole('button', { name: 'Play New on NNTune' }).click();
	await miniLink(page).press('Enter');
	const controls = page.getByTestId('expanded-controls');
	await controls.getByRole('button', { name: 'Pause', exact: true }).click();
	const summary = page.getByText('Lyrics', { exact: true });
	await expect(summary).toBeVisible();
	const interval = 90_000;
	await page.clock.fastForward(interval);
	expect(requests).toBe(0);

	await summary.click();
	await expect(page.getByText('Timed line', { exact: true })).toBeVisible();
	for (const text of ['Plain line', 'Instrumental', 'No lyrics available.', 'Lyrics are unavailable right now.']) {
		await page.clock.fastForward(interval);
		await expect(page.getByText(text, { exact: true })).toBeVisible();
	}

	const stale = page.waitForRequest(url(first.id));
	await page.clock.fastForward(interval);
	await stale;
	try {
		await controls.getByRole('button', { name: 'Next track' }).click();
		await expect(page.getByRole('heading', { name: second.title })).toBeVisible();
	} finally {
		delayed.resolve();
	}
	await expect(page.getByText('Stale line', { exact: true })).toHaveCount(0);

	await summary.click();
	await expect(page.getByText('New track line', { exact: true })).toBeVisible();
	await summary.click();
	await page.clock.fastForward(interval);
	expect(newTrackRequests).toBe(1);
});

for (const [width, height] of [[1040, 1080], [412, 915]]) {
	test(`open lyrics keep the cover in view and scroll to the last line at ${width}px`, async ({ page }) => {
		const id = '11111111-2222-4333-8444-555555555557';
		const lines = Array.from({ length: 80 }, (_, index) => ({ tMs: index * 1000, text: `Lyric line ${index + 1}` }));
		await page.setViewportSize({ width, height });
		await mockLibraryAudio(page);
		await page.route('**/api/library', (route) => route.fulfill({ json: [{ ...track, id }] }));
		await page.route(`**/v1/tracks/${id}/lyrics`, (route) =>
			route.fulfill({ json: { trackId: id, source: 'lrclib', synced: true, instrumental: false, lines, plain: null } }));
		await page.goto('/library/tracks');
		await page.getByRole('button', { name: 'Play New on NNTune' }).click();
		await miniLink(page).press('Enter');
		const cover = page.getByTestId('expanded-media').getByTestId('track-artwork');
		await expect(cover).toBeInViewport({ ratio: 1 });
		const before = await cover.boundingBox();

		await page.getByText('Lyrics', { exact: true }).click();
		const last = page.getByText('Lyric line 80', { exact: true });
		await expect(page.getByText('Lyric line 1', { exact: true })).toBeVisible();
		await expect(cover).toBeInViewport({ ratio: 1 });
		await expect.poll(async () => Math.round((await cover.boundingBox())!.y)).toBe(Math.round(before!.y));

		await page.getByText('Lyric line 1', { exact: true }).hover();
		await expect(async () => {
			await page.mouse.wheel(0, 600);
			await expect(last).toBeInViewport({ ratio: 1, timeout: 300 });
		}).toPass({ timeout: 15_000 });
		// Stacked on a phone the page itself scrolls past the cover; side by side the cover stays put.
		if (width >= 704) await expect(cover).toBeInViewport({ ratio: 1 });
	});
}

test('a short route leaves the mobile mini-player in view', async ({ page }) => {
	await page.setViewportSize({ width: 390, height: 1200 });
	await startPlayback(page);
	await tab(page, 'Search').click();
	await expect(page).toHaveURL(/\/search$/);
	await expect(miniLink(page)).toBeInViewport({ ratio: 1 });
	const [mini, tabs] = await Promise.all([
		page.getByTestId('player-bar').boundingBox(),
		page.getByTestId('shell-tabbar').boundingBox()
	]);
	expect(mini!.y + mini!.height + 8).toBeCloseTo(tabs!.y, 1);
});

async function prepareLogout(actor: Page) {
	await actor.route('**/v1/session/logout', (route) => route.fulfill({ json: { ok: true } }));
	await actor.goto('/home');
	await expect(actor.locator('html')).toHaveAttribute('data-hydrated', '');
	await actor.getByRole('button', { name: 'Account menu' }).click();
	return actor.getByRole('menuitem', { name: 'Sign out' });
}

test('a logout in another tab drops identity and stops the decoder while expanded', async ({ page }) => {
	await page.addInitScript(() => sessionStorage.setItem('nntune.library.auth-context.v1', 'expanded-logout-fixture'));
	await page.setViewportSize({ width: 390, height: 844 });
	const decoder = await startPlayback(page);
	await miniLink(page).click();
	await expectExpanded(page);
	await expect(enterFullscreen(page)).toBeVisible();
	const favorite = page.getByRole('button', { name: `Favorite ${track.title}`, exact: true });
	await expect(favorite).toBeVisible();

	const actor = await page.context().newPage();
	try {
		const signOut = await prepareLogout(actor);
		await signOut.click();
		await expect(actor).toHaveURL(/\/login$/);
	} finally {
		await actor.close();
	}

	await expect(page).toHaveURL(/\/now-playing$/);
	await expect(page.getByText('Nothing playing.', { exact: false })).toBeVisible();
	await expect(enterFullscreen(page)).toHaveCount(0);
	await expect(favorite).toHaveCount(0);
	await expect(page.getByText(track.title, { exact: false })).toHaveCount(0);
	await expect(page.getByText(track.artist, { exact: false })).toHaveCount(0);
	await expect(page.getByTestId('mini-player')).toHaveCount(0);
	await expect(page.locator('audio')).toHaveCount(0);
	expect(await decoder.evaluate((node) => node.paused && !node.isConnected)).toBe(true);
});

const enterFullscreen = (page: Page) => page.getByRole('button', { name: 'Full screen', exact: true });
const exitFullscreen = (page: Page) => page.getByRole('button', { name: 'Exit full screen', exact: true });
const back = (page: Page) => page.getByRole('main').getByRole('button', { name: 'Back', exact: true });
const noFullscreen = (page: Page) => page.evaluate(() => document.fullscreenElement === null);

async function openDesktopExpanded(page: Page) {
	await page.setViewportSize({ width: 1280, height: 800 });
	const decoder = await startPlayback(page);
	await expect(enterFullscreen(page)).toBeHidden();
	await desktopLink(page).press('Enter');
	await expectExpanded(page);
	await expect(enterFullscreen(page)).toBeVisible();
	return decoder;
}

test('fullscreen exit focuses the heading after logout clears the track', async ({ page }) => {
	const actor = await page.context().newPage();
	const signOut = await prepareLogout(actor);
	await page.bringToFront();
	await openDesktopExpanded(page);
	await enterFullscreen(page).click();
	await expect(exitFullscreen(page)).toBeFocused();

	// Exercise the real logout handler without changing the fullscreen tab.
	await signOut.evaluate((button: HTMLButtonElement) => button.click());
	await expect(actor).toHaveURL(/\/login$/);
	await expect(page.getByText('Nothing playing.', { exact: false })).toBeVisible();
	await expect(page.locator('audio')).toHaveCount(0);
	await expect(exitFullscreen(page)).toBeVisible();
	await page.evaluate(() => document.exitFullscreen());
	await expect(exitFullscreen(page)).toHaveCount(0);
	await expect(enterFullscreen(page)).toHaveCount(0);
	await expect(heading(page)).toBeFocused();
	await expect(page).toHaveURL(/\/now-playing$/);
});

for (const paused of [true, false]) {
	test(`native fullscreen preserves the ${paused ? 'paused' : 'playing'} decoder across entry, exit and Back`, async ({ page }) => {
		const decoder = await openDesktopExpanded(page);
		if (paused) {
			await decoder.evaluate((node) => new Promise<void>((resolve) => {
				node.addEventListener('pause', () => resolve(), { once: true });
				node.pause();
			}));
		}
		const before = await decoder.evaluate((node) => {
			for (const event of ['loadstart', 'play', 'pause', 'seeking']) {
				node.addEventListener(event, () => { node.dataset.fullscreenMediaEvent = event; });
			}
			// Record even no-op commands while keeping the real WAV playback and clock.
			const media = HTMLMediaElement.prototype;
			for (const command of ['play', 'pause', 'load', 'fastSeek'] as const) {
				const original = media[command];
				if (typeof original !== 'function') continue;
				Object.defineProperty(media, command, {
					value: function (this: HTMLMediaElement, ...args: unknown[]) {
						node.dataset.fullscreenMediaCommand = command;
						return Reflect.apply(original, this, args);
					}
				});
			}
			const clock = Object.getOwnPropertyDescriptor(media, 'currentTime')!;
			Object.defineProperty(media, 'currentTime', {
				...clock,
				set(this: HTMLMediaElement, value: number) {
					node.dataset.fullscreenMediaCommand = 'currentTime';
					clock.set!.call(this, value);
				}
			});
			return { source: node.currentSrc, position: node.currentTime };
		});
		let position = before.position;
		const time = () => decoder.evaluate((node) => node.currentTime);
		const expectSamePlayback = async () => {
			await expect(page.locator('audio')).toHaveCount(1);
			expect(await decoder.evaluate((node) => ({
				sameNode: document.querySelector('audio[data-testid="audio-player"]') === node,
				source: node.currentSrc,
				paused: node.paused,
				event: node.dataset.fullscreenMediaEvent,
				command: node.dataset.fullscreenMediaCommand,
				insideFullscreen: document.fullscreenElement?.contains(node) ?? false
			}))).toEqual({
				sameNode: true, source: before.source, paused, event: undefined,
				command: undefined, insideFullscreen: false
			});
			if (paused) expect(await time()).toBeCloseTo(position, 3);
			else await expect.poll(time).toBeGreaterThan(position + 0.1);
			position = await time();
		};

		const enter = enterFullscreen(page);
		const exit = exitFullscreen(page);
		await enter.press('Enter');
		await expect(exit).toBeFocused();
		await expect.poll(() => page.evaluate(() => {
			const surface = document.fullscreenElement;
			return surface?.matches('main#main-content') === true &&
				surface.contains(document.elementFromPoint(8, 8));
		})).toBe(true);
		await expectSamePlayback();

		await exit.click();
		await expect.poll(() => noFullscreen(page)).toBe(true);
		await expect(enter).toBeFocused();
		await expectSamePlayback();

		await enter.click();
		await expect(exit).toBeVisible();
		await back(page).focus();
		// Headless Chromium does not reliably route Escape through browser chrome.
		// A native exit outside the app exercises that same fullscreenchange path.
		await page.evaluate(() => document.exitFullscreen());
		await expect(enter).toBeFocused();
		await expectSamePlayback();

		await enter.click();
		await expect(exit).toBeVisible();
		await back(page).click();
		await expect(page).toHaveURL(/\/library\/tracks$/);
		await expect.poll(() => noFullscreen(page)).toBe(true);
		await expect(enter).toHaveCount(0);
		await expectSamePlayback();
		await expect(page.getByTestId('library-now-playing')).toContainText(track.title);
		await expect(nextButton(page)).toBeVisible();
	});
}

test('refused fullscreen entry and exit are truthful and retryable', async ({ page }) => {
	await page.addInitScript(() => {
		const request = Element.prototype.requestFullscreen;
		const exit = Document.prototype.exitFullscreen;
		let refuseEntry = true;
		let refuseExit = true;
		Element.prototype.requestFullscreen = function (options) {
			if (!refuseEntry) return request.call(this, options);
			refuseEntry = false;
			return Promise.reject(new TypeError('Fixture refused entry'));
		};
		Document.prototype.exitFullscreen = function () {
			if (!refuseExit) return exit.call(this);
			refuseExit = false;
			return Promise.reject(new TypeError('Fixture refused exit'));
		};
	});
	await openDesktopExpanded(page);
	const enter = enterFullscreen(page);
	const exit = exitFullscreen(page);
	const status = page.getByRole('main').locator('.fullscreen-control[role="status"]');
	await expect(status).toBeEmpty();
	const statusElement = await status.elementHandle();
	await enter.click();
	await expect(status).toHaveText('Could not enter full screen.');
	expect(await status.evaluate((element, original) => element === original, statusElement)).toBe(true);
	await expect.poll(() => noFullscreen(page)).toBe(true);
	await expect(enter).toBeFocused();

	await enter.click();
	await expect(exit).toBeFocused();
	await expect(page.getByText('Could not enter full screen.')).toHaveCount(0);
	await exit.click();
	await expect(status).toHaveText('Could not exit full screen.');
	expect(await status.evaluate((element, original) => element === original, statusElement)).toBe(true);
	await expect(exit).toBeFocused();
	await expect.poll(() => noFullscreen(page)).toBe(false);

	// The first app exit was refused. A subsequent browser-driven exit must
	// clear its status and restore focus even though the app button was not used.
	await back(page).focus();
	await page.evaluate(() => document.exitFullscreen());
	await expect(enter).toBeFocused();
	await expect.poll(() => noFullscreen(page)).toBe(true);
	await expect(page.getByText('Could not exit full screen.')).toHaveCount(0);
	await expect(page).toHaveURL(/\/now-playing$/);
});

test('leaving with entry pending retires the fullscreen request without affecting the next visit', async ({ page }) => {
	await page.addInitScript(() => {
		const request = Element.prototype.requestFullscreen;
		let hold = true;
		Element.prototype.requestFullscreen = function (options) {
			if (!hold) return request.call(this, options);
			this.setAttribute('data-held-fullscreen-requests', String(
				Number(this.getAttribute('data-held-fullscreen-requests')) + 1
			));
			return new Promise<void>((_, reject) => {
				document.addEventListener('release-fullscreen-fixture', () => {
					hold = false;
					reject(new TypeError('Fixture request retired'));
				}, { once: true });
			});
		};
	});
	await openDesktopExpanded(page);
	const enter = enterFullscreen(page);
	await enter.click();
	await expect(enter).toBeDisabled();
	await enter.evaluate((button) => (button as HTMLButtonElement).click());
	await expect(page.getByRole('main')).toHaveAttribute('data-held-fullscreen-requests', '1');
	await back(page).click();
	await expect(page).toHaveURL(/\/library\/tracks$/);
	// The URL changes before Kit commits the route. Wait for the old visit to be
	// torn down so Forward starts a new one instead of superseding Back.
	await expect(heading(page)).toHaveCount(0);
	await page.goForward();
	await expectExpanded(page);
	await page.evaluate(() => document.dispatchEvent(new Event('release-fullscreen-fixture')));
	await expect(enter).toBeEnabled();
	await expect(heading(page)).toBeFocused();
	await expect(page.getByText('Could not enter full screen.')).toHaveCount(0);
	await enter.click();
	await expect(exitFullscreen(page)).toBeFocused();
});

test('Forward issued while Back is still in flight still focuses the heading', async ({ page }) => {
	await openDesktopExpanded(page);
	// Traverse forward from inside Back's own popstate. SvelteKit has not committed
	// the library route yet, so the superseding navigation reports `from` as /now-playing.
	await page.evaluate(() => addEventListener('popstate', () => history.forward(), { once: true }));
	await back(page).click();
	await expectExpanded(page);
});

test('lyrics a member closed stay closed on the next track', async ({ page }) => {
	const first = { ...track, id: '11111111-2222-4333-8444-555555555555' };
	const second = { ...nextTrack, id: '11111111-2222-4333-8444-555555555556', streamUrl: track.streamUrl };
	await page.setViewportSize({ width: 1440, height: 900 });
	await mockLibraryAudio(page);
	await page.route('**/api/library', (route) => route.fulfill({ json: [first, second] }));
	await page.route('**/v1/tracks/*/lyrics', (route) => route.fulfill({ json: {
		trackId: new URL(route.request().url()).pathname.split('/')[3], source: 'lrclib', synced: false, instrumental: false, lines: [], plain: 'A lyric line'
	} }));
	await page.goto('/library/tracks');
	await page.getByRole('button', { name: 'Play New on NNTune' }).click();
	await page.locator('#nt-player-lyrics').click();
	const lyrics = page.locator('details.lyrics');
	await expect(lyrics).toHaveAttribute('open', '');
	await lyrics.getByText('Lyrics', { exact: true }).click();
	await expect(lyrics).not.toHaveAttribute('open', '');
	await page.getByTestId('expanded-controls').getByRole('button', { name: 'Next track' }).click();
	await expect(page.getByRole('heading', { name: second.title })).toBeVisible();
	await expect(lyrics).not.toHaveAttribute('open', '');
});
