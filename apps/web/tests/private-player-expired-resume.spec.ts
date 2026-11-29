import { expect, type BrowserContext, type Page } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { fixtureCookie, hasFixtureSession, serveFlac, test } from './helpers/private-music-fixture.js';

type InvitedPage = { page: Page; context: BrowserContext; origin: string };

async function startPrivatePlayback({ page, context, origin }: InvitedPage) {
	const { library, player } = PRIVATE_MUSIC;
	const tracks = ['Paused tone', 'First upcoming tone', 'Second upcoming tone'].map((title, index) => ({
		id: `00000000-0000-4000-8000-00000000011${index}`, title, duration_ms: 14_000
	}));
	let libraryTracks = tracks;
	const [selected] = tracks;
	const tone = privateStagingAudio().find(({ file }) => file === 'tone-a.flac')!;
	const member = 'synthetic-listener', binding = 'A'.repeat(43), playId = `private_browser_${'a'.repeat(22)}`;
	const playsUrl = origin + player.plays;
	const grantLifetime = 134_000; // 14 seconds of media plus the private browser window's slack.
	let now = Date.UTC(2026, 0, 1);
	const clockSkew = 12 * 60 * 60 * 1000;
	let expiresAt = 0, sessionId = '';
	const mediaPath = () => `${player.plays}/media/${selected.id}/${sessionId}/${playId}`;
	const plays: unknown[] = [], listenEvents: string[] = [];
	let allowRenewal = Promise.resolve();

	await page.clock.setFixedTime(now - clockSkew);
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.addCookies([{ name: fixtureCookie, value: member, url: origin, httpOnly: true }]);
	await page.route(`${origin}/v1/me/likes/session`, async (route) => hasFixtureSession(await route.request().headerValue('cookie'), member)
		? route.fulfill({ json: { session_binding: binding } }) : route.fulfill({ status: 401 }));
	await page.route(origin + library.api, async (route) => hasFixtureSession(await route.request().headerValue('cookie'), member)
		? route.fulfill({ headers: { 'x-nntune-session-binding': binding }, json: libraryTracks }) : route.fulfill({ status: 401 }));
	await page.route(`${playsUrl}/events**`, (route) => {
		listenEvents.push(route.request().url());
		return route.fulfill({ status: 404 });
	});
	await page.route(playsUrl, async (route) => {
		const request = route.request();
		const input = request.postDataJSON();
		plays.push(input);
		if (request.method() !== 'POST' || !hasFixtureSession(await request.headerValue('cookie'), member) ||
			await request.headerValue('x-nntune-browser-playback') !== '1' ||
			await request.headerValue('x-nntune-session-binding') !== binding || input?.track_id !== selected.id) {
			return route.fulfill({ status: 404 });
		}
		if (!sessionId && input.play_id === undefined && typeof input.session_id === 'string' &&
			/^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/.test(input.session_id)) {
			sessionId = input.session_id;
		} else {
			if (input.session_id !== sessionId || input.play_id !== playId) return route.fulfill({ status: 404 });
			await allowRenewal;
		}
		if (now >= expiresAt) expiresAt = now + grantLifetime;
		return route.fulfill({ headers: { 'x-nntune-playback-ttl': String((expiresAt - now) / 1000) }, json: {
			trackId: selected.id, playbackSessionId: sessionId, sessionBinding: binding, playId, durationMs: selected.duration_ms
		} });
	});
	await page.route(`${playsUrl}/media/**`, async (route) => {
		if (now >= expiresAt || route.request().url() !== origin + mediaPath() ||
			!hasFixtureSession(await route.request().headerValue('cookie'), member)) return route.fulfill({ status: 404 });
		return serveFlac(route, tone.body);
	});

	const playerRegion = page.getByRole('region', { name: 'Player', exact: true });
	const transport = page.getByRole('group', { name: 'Playback controls', exact: true });
	const play = transport.getByRole('button', { name: 'Play', exact: true });
	const pause = transport.getByRole('button', { name: 'Pause', exact: true });
	const audio = playerRegion.getByTestId(player.audio);
	const expectQueue = async () => {
		await expect(page.locator(player.currentQueueItem)).toHaveAttribute(player.queueId, selected.id);
		await expect(playerRegion.getByTestId('library-now-playing')).toHaveText(selected.title);
		await expect.poll(() => page.getByTestId(player.queueItem).evaluateAll(
			(items, attr) => items.map((item) => item.getAttribute(attr)), player.queueId
		)).toEqual(tracks.map(({ id }) => id));
	};
	await page.goto(origin + library.path);
	for (const { id } of tracks) {
		await page.getByTestId(library.item).and(page.locator(`[${library.id}="${id}"]`)).locator(library.select).click();
	}
	await expectQueue();
	await play.click();
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 1)).toBe(true);
	const initial = { track_id: selected.id, session_id: sessionId };
	const continuation = { ...initial, play_id: playId };
	const readRange = () => page.evaluate(async (src) => {
		const response = await fetch(src, { cache: 'no-store', headers: { range: 'bytes=0-3' } });
		return { status: response.status, bytes: await response.text() };
	}, mediaPath());
	const expireGrant = async () => {
		now += grantLifetime;
		await page.clock.setFixedTime(now - clockSkew);
	};
	const holdRenewal = () => {
		const renewal = Promise.withResolvers<void>();
		allowRenewal = renewal.promise;
		return renewal.resolve;
	};
	const addLibraryTrack = (track: typeof selected) => { libraryTracks = [...libraryTracks, track]; };
	return { audio, play, pause, selected, addLibraryTrack, expectQueue, initial, continuation, plays, listenEvents, readRange,
		expireGrant, holdRenewal, playsUrl, mediaUrl: origin + mediaPath() };
}

test('private Play resumes the same listen after its grant expires during Pause', async ({ page, context, origin }) => {
	const { audio, play, pause, expectQueue, initial, continuation, plays, listenEvents, readRange,
		expireGrant, holdRenewal, mediaUrl } = await startPrivatePlayback({ page, context, origin });
	const expectedPlays = [initial];
	for (let attempt = 0; attempt < 2; attempt++) {
		await pause.click();
		await expect(audio).toHaveJSProperty('paused', true);
		const resume = await audio.evaluateHandle((node: HTMLAudioElement) => {
			const observation = { node, pausedAt: node.currentTime, starts: [] as number[], discontinuities: [] as string[] };
			node.addEventListener('play', () => observation.starts.push(node.currentTime), { once: true });
			for (const event of ['seeking', 'emptied', 'loadstart']) {
				node.addEventListener(event, () => observation.discontinuities.push(event), { once: true });
			}
			return observation;
		});
		await expireGrant();
		expect(await readRange()).toEqual({ status: 404, bytes: '' });
		await expectQueue();
		expect(plays).toEqual(expectedPlays);
		const releaseRenewal = holdRenewal();
		expectedPlays.push(continuation);
		try {
			await play.click();
			await expect.poll(() => plays).toEqual(expectedPlays);
			await expect(audio).toHaveJSProperty('paused', true);
			expect(await resume.evaluate(({ starts }) => starts)).toEqual([]);
		} finally {
			releaseRenewal();
		}
		await expect.poll(() => resume.evaluate(({ node, pausedAt }) => !node.paused && !node.error && node.currentTime > pausedAt + 0.2)).toBe(true);
		const { pausedAt, starts, discontinuities } = await resume.evaluate(({ pausedAt, starts, discontinuities }) =>
			({ pausedAt, starts, discontinuities }));
		expect(starts).toHaveLength(1);
		// The queued play event can run after the native decoder has advanced.
		expect(starts[0]).toBeGreaterThanOrEqual(pausedAt - 0.05);
		expect(discontinuities).toEqual([]);
		await expect(audio).toHaveJSProperty('currentSrc', mediaUrl);
		expect(await readRange()).toEqual({ status: 206, bytes: 'fLaC' });
		await expectQueue();
		await resume.dispose();
	}
	expect(plays).toEqual(expectedPlays);
	expect(listenEvents).toEqual([]);
});

declare global {
	interface Window {
		__privateRenewalActions?: Partial<Record<'play' | 'pause', MediaSessionActionHandler>>;
	}
}

async function checkPauseDuringRenewal({ page, context, origin }: InvitedPage, navigateWhileHeld: boolean) {
	await page.addInitScript(() => {
		const session = navigator.mediaSession;
		const register = session.setActionHandler.bind(session);
		const actions: NonNullable<Window['__privateRenewalActions']> = {};
		window.__privateRenewalActions = actions;
		session.setActionHandler = (action, handler) => {
			register(action, handler);
			if (action === 'play' || action === 'pause') actions[action] = handler ?? undefined;
		};
	});
	const mediaAction = (action: 'play' | 'pause') => page.evaluate((action) => {
		const handler = window.__privateRenewalActions?.[action];
		if (!handler) throw new Error(`Missing Media Session ${action} handler`);
		handler({ action });
	}, action);
	const { audio, play, pause, selected, addLibraryTrack, expectQueue, initial, continuation, plays, listenEvents, readRange,
		expireGrant, holdRenewal, playsUrl, mediaUrl } = await startPrivatePlayback({ page, context, origin });
	const probe = await audio.evaluateHandle((node: HTMLAudioElement) => {
		const starts: number[] = [], discontinuities: string[] = [];
		const nativePlay = node.play.bind(node);
		node.play = () => {
			starts.push(node.currentTime);
			return nativePlay();
		};
		for (const event of ['seeking', 'emptied', 'loadstart']) {
			node.addEventListener(event, () => discontinuities.push(event));
		}
		return { node, starts, discontinuities, pausedAtGesture: [] as boolean[] };
	});

	await expireGrant();
	if (!navigateWhileHeld) {
		// A matching Play action on an already-playing decoder does not renew or restart it.
		const activeAt = await probe.evaluate(({ node }) => node.currentTime);
		await mediaAction('play');
		await expect(pause).toBeVisible();
		await expect.poll(() => probe.evaluate(({ node }) => node.currentTime)).toBeGreaterThan(activeAt + 0.2);
	}
	expect(await readRange()).toEqual({ status: 404, bytes: '' });
	expect(plays).toEqual([initial]);
	expect(await probe.evaluate(({ starts }) => starts)).toEqual([]);

	await pause.click();
	await expect(audio).toHaveJSProperty('paused', true);
	const saved = await probe.evaluate(({ node }) => node.currentTime);
	expect(saved).toBeGreaterThan(1);

	const expectPausedDecoder = async () => {
		await expect(play).toBeVisible();
		expect(await audio.evaluate((node: HTMLAudioElement, original) => ({
			sameNode: node === original.node, paused: node.paused, time: node.currentTime,
			source: node.currentSrc, failed: node.error !== null,
			starts: original.starts, discontinuities: original.discontinuities
		}), probe)).toEqual({
			sameNode: true, paused: true, time: saved, source: mediaUrl, failed: false, starts: [], discontinuities: []
		});
	};
	const main = page.getByRole('main');
	const openNowPlaying = async () => {
		await page.getByTestId('shell-rail').getByRole('link', { name: 'Now Playing', exact: true }).press('Enter');
		await expect(page).toHaveURL(origin + '/now-playing');
		await expect(main.getByRole('heading', { name: selected.title, exact: true })).toBeVisible();
		await expectPausedDecoder();
	};

	const releaseRenewal = holdRenewal();
	const renewed = page.waitForResponse(playsUrl);
	try {
		await play.click();
		await expect.poll(() => plays).toEqual([initial, continuation]);
		// The compact transport shows Play while the native decoder is paused.
		await mediaAction('pause');
		await expectPausedDecoder();
		if (navigateWhileHeld) {
			await openNowPlaying();
			const { library } = PRIVATE_MUSIC;
			const newTrack = { id: '00000000-0000-4000-8000-000000000113', title: 'New Library tone', duration_ms: 14_000 };
			addLibraryTrack(newTrack);
			await main.getByRole('button', { name: 'Back', exact: true }).press('Enter');
			await expect(page).toHaveURL(origin + library.path);
			await expect(main.getByRole('heading', { name: 'Library', exact: true })).toBeVisible();
			await expect(main.getByTestId(library.item).filter({ hasText: newTrack.title })).toBeVisible();
			await expectQueue();
			await expectPausedDecoder();
			await openNowPlaying();
			expect(await readRange()).toEqual({ status: 404, bytes: '' });
			expect(plays).toEqual([initial, continuation]);
		}
	} finally {
		releaseRenewal();
	}
	const response = await renewed;
	expect(response.status()).toBe(200);
	expect(await response.finished()).toBeNull();
	expect(await readRange()).toEqual({ status: 206, bytes: 'fLaC' });
	if (!navigateWhileHeld) await expectQueue();
	await expectPausedDecoder();
	expect(plays).toEqual([initial, continuation]);

	// Capture the state at each trusted Play gesture while waiting for the previous attempt to clear.
	await play.evaluate((button, observation) => {
		button.addEventListener('click', (event) => {
			observation.pausedAtGesture.push(event.isTrusted && observation.node.paused && observation.starts.length === 0);
		}, { capture: true });
	}, probe);
	const expectedPlays = [initial, continuation, continuation];
	const releaseResume = holdRenewal();
	try {
		// A response can finish before the Player clears its pending renewal. Only an
		// accepted Play can send the next continuation. Hold that reply during the poll.
		await expect.poll(async () => {
			if (plays.length === 2) await play.click();
			return plays;
		}).toEqual(expectedPlays);
		await expect(audio).toHaveJSProperty('paused', true);
		expect(await probe.evaluate(({ starts }) => starts)).toEqual([]);
	} finally {
		releaseResume();
	}
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement, { original, saved }) =>
		node === original.node && !node.paused && !node.error && node.currentTime > saved + 0.2,
	{ original: probe, saved })).toBe(true);
	const { starts, discontinuities, pausedAtGesture } = await probe.evaluate(({ starts, discontinuities, pausedAtGesture }) =>
		({ starts, discontinuities, pausedAtGesture }));
	expect(pausedAtGesture.length).toBeGreaterThan(0);
	expect(pausedAtGesture).not.toContain(false);
	expect(starts).toEqual([saved]);
	expect(discontinuities).toEqual([]);
	await expect(audio).toHaveJSProperty('currentSrc', mediaUrl);
	if (navigateWhileHeld) {
		await expect(main.getByRole('heading', { name: selected.title, exact: true })).toBeVisible();
	} else {
		await expectQueue();
	}
	expect(plays).toEqual(expectedPlays);
	expect(listenEvents).toEqual([]);
	await probe.dispose();
}

test('Media Session Pause holds after private grant renewal until explicit Play', async ({ page, context, origin }) => {
	await checkPauseDuringRenewal({ page, context, origin }, false);
});

test('private grant renewal preserves Pause across Library and Now Playing until explicit Play', async ({ page, context, origin }) => {
	await checkPauseDuringRenewal({ page, context, origin }, true);
});
