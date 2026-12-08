import { expect, type Request } from '@playwright/test';
import { fixtureCookie, hasFixtureSession, serveFlac, test } from './helpers/private-music-fixture.js';
import { assertCuratedLibrary, PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { freshTrialPublication, privateStagingAudio, PRIVATE_TRIAL_UPLOAD } from '../../../e2e/helpers/private-staging-fixture.js';
import { seekProofFailure, seekViaPlayerUi, waitForPaused } from '../../../e2e/helpers/player-ui.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { LIBRARY_AUTH_CONTEXT_KEY, LIBRARY_SNAPSHOT_KEY } from '../src/lib/library/cache.js';

const uploadedId = '00000000-0000-4000-8000-000000000001';
const companionId = '00000000-0000-4000-8000-000000000002';
const binding = 'A'.repeat(43);
const playId = '00000000-0000-4000-8000-000000000003';
const isListener = (cookie: string | null) => hasFixtureSession(cookie, 'synthetic-listener');

test('fresh private publication keeps its Library ID as display metadata arrives', async ({ page, browser, origin }) => {
	const upload = privateStagingAudio().find(({ file }) => file === 'tone-a.flac')!;
	const companion = privateStagingAudio().find(({ file }) => file === 'tone-b.flac')!;
	const rows = page.getByTestId(PRIVATE_MUSIC.library.item);
	const refresh = page.getByRole('button', { name: PRIVATE_MUSIC.library.refresh, exact: true });
	const ids = () => rows.evaluateAll((items) => items.map((row) => row.getAttribute('data-id')!));
	const row = (id: string) => rows.and(page.locator(`[data-id="${id}"]`));
	const readSnapshotItems = () => page.evaluate(({ contextKey, snapshotKey }) => {
		const context = sessionStorage.getItem(contextKey);
		const snapshot = context && sessionStorage.getItem(`${snapshotKey}.${context}`);
		return snapshot ? JSON.parse(snapshot).items : null;
	}, { contextKey: LIBRARY_AUTH_CONTEXT_KEY, snapshotKey: LIBRARY_SNAPSHOT_KEY });
	const pendingTrack = {
		id: uploadedId, title: 'Synthetic Copper Tone', duration_ms: 14_000, artist: null, release: null
	};
	const enrichedTrack = { ...pendingTrack, artist: 'Synthetic Signal Lab', release: 'Synthetic Copper Album' };
	const companionTrack = {
		id: companionId, title: 'Queue companion', artist: 'Synthetic Queue Artist', release: 'Synthetic Queue Album', duration_ms: 9_000
	};
	const grantUrl = origin + PRIVATE_MUSIC.player.plays;
	const playbackRequests: string[] = [];
	page.on('request', (request) => {
		const url = request.url();
		if (url === grantUrl || url.startsWith(`${grantUrl}/media/`)) playbackRequests.push(new URL(url).pathname);
	});
	let libraryItems: (typeof pendingTrack | typeof enrichedTrack)[] = [companionTrack];
	let revoked = false;
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => libraryItems,
		playableTrackId: () => libraryItems.find(({ id }) => id === uploadedId)?.id,
		audio: upload.body,
		isRevoked: () => revoked
	});

	const anonymous = page.waitForResponse((response) => response.url() === `${origin}${PRIVATE_MUSIC.library.api}`);
	await page.goto(`${origin}${PRIVATE_MUSIC.library.path}`);
	expect((await anonymous).status()).toBe(401);
	await expect(rows).toHaveCount(0);
	await fixture.signIn();
	await page.reload();
	await expect(row(companionId)).toBeVisible();
	const before = await ids();
	expect(before).toEqual([companionId]);

	// The browser keeps the invited session. A separate request uses the owner cookie.
	const owner = await browser.newContext({ serviceWorkers: 'block' });
	try {
		await owner.addCookies([{ name: fixtureCookie, value: 'synthetic-owner', url: origin, httpOnly: true }]);
		await owner.route(`${origin}${PRIVATE_TRIAL_UPLOAD}`, async (route) => {
			const call = route.request();
			if (call.method() !== 'POST' || await call.headerValue('cookie') !== `${fixtureCookie}=synthetic-owner` ||
				await call.headerValue('origin') !== origin || await call.headerValue('authorization')) return route.fulfill({ status: 404 });
			if (!call.postDataBuffer()?.equals(upload.body)) return route.fulfill({ status: 400 });
			// The admitted row is already readable while its optional display fields are absent.
			libraryItems = [companionTrack, pendingTrack];
			return route.fulfill({ json: { trackId: uploadedId, sha256: upload.sha256 } });
		});
		const ownerPage = await owner.newPage();
		await ownerPage.goto(`${origin}/api/build`);
		const receipt = await ownerPage.evaluate(async ({ path, bytes }) => {
			const response = await fetch(path, { method: 'POST', headers: { 'Content-Type': 'audio/flac' }, body: Uint8Array.from(bytes) });
			return { status: response.status, body: await response.text() };
		}, { path: PRIVATE_TRIAL_UPLOAD, bytes: [...upload.body] });
		expect(receipt.status).toBe(200);
		const fresh = freshTrialPublication(receipt.body, upload.sha256, before);
		await refresh.click();
		await expect(row(fresh.trackId).getByRole('button', { name: pendingTrack.title, exact: true })).toBeVisible();
		await expect.poll(ids).toEqual([companionId, fresh.trackId]);
		await expect.poll(readSnapshotItems).toEqual([companionTrack, pendingTrack]);

		// Move both rows so a lookup by their previous positions would swap the details.
		libraryItems = [enrichedTrack, companionTrack];
		await refresh.click();
		await expect(row(fresh.trackId).getByRole('button', {
			name: `${enrichedTrack.title} — ${enrichedTrack.artist}`, exact: true
		})).toBeVisible();
		await expect(row(companionId).getByRole('button', {
			name: `${companionTrack.title} — ${companionTrack.artist}`, exact: true
		})).toBeVisible();
		await expect.poll(readSnapshotItems).toEqual([enrichedTrack, companionTrack]);
		const order = assertCuratedLibrary([upload.sha256, companion.sha256], [fresh, { trackId: companionId, sha256: companion.sha256 }], await ids());
		expect(order).toEqual([fresh.trackId, companionId]);
		for (const id of order) await row(id).locator(PRIVATE_MUSIC.library.select).click();
	} finally {
		await owner.close();
	}

	const player = page.getByRole('region', { name: 'Player', exact: true });
	const audio = page.getByTestId(PRIVATE_MUSIC.player.audio);
	const active = page.locator(PRIVATE_MUSIC.player.currentQueueItem);
	await expect(active).toHaveAttribute(PRIVATE_MUSIC.player.queueId, uploadedId);
	await expect(audio).toHaveCount(0);
	expect(playbackRequests, 'Playback requests before Play').toEqual([]);
	await player.getByRole('button', { name: 'Play', exact: true }).click();
	await expect.poll(() => audio.evaluate((el: HTMLAudioElement) => !el.paused && el.currentTime > 0.2)).toBe(true);
	await expect(audio).toHaveAttribute('src', fixture.mediaPath(uploadedId));
	await expect.poll(() => page.evaluate(() => {
		const metadata = navigator.mediaSession?.metadata;
		return metadata && { title: metadata.title, artist: metadata.artist, album: metadata.album };
	})).toEqual({ title: enrichedTrack.title, artist: enrichedTrack.artist, album: enrichedTrack.release });
	await player.getByRole('button', { name: 'Pause', exact: true }).click();
	await waitForPaused(audio, true, 5_000, 'Player did not pause');
	await audio.evaluate((el) => el.addEventListener('seeked', () => { el.dataset.seeked = 'yes'; }, { once: true }));
	const { fraction } = await seekViaPlayerUi(page, audio, 0.55);
	await expect(audio).toHaveAttribute('data-seeked', 'yes');
	expect(seekProofFailure(await waitForPaused(audio, true, 5_000, 'Seek did not finish paused'), fraction, true)).toBeNull();
	await page.getByTestId(PRIVATE_MUSIC.player.next).click();
	await expect(active).toHaveAttribute(PRIVATE_MUSIC.player.queueId, companionId);

	revoked = true;
	await refresh.click();
	await expect(page.getByText(PRIVATE_MUSIC.library.forbidden, { exact: true })).toBeVisible();
	await expect(rows).toHaveCount(0);
	await expect(page.getByTestId(PRIVATE_MUSIC.player.queueItem)).toHaveCount(0);
});

test('invited playback keeps the arranged queue and seek position across Library navigation', async ({ page, context, origin }) => {
	const tone = privateStagingAudio().find(({ file }) => file === 'tone-a.flac')!;
	const selected = { id: '00000000-0000-4000-8000-000000000004', title: 'Selected Tone', duration_ms: 14_000 };
	const catalogue = [
		{ id: uploadedId, title: 'First Tone', duration_ms: 14_000 },
		{ id: companionId, title: 'Second Tone', duration_ms: 14_000 },
		selected
	];
	const { library, player: contract } = PRIVATE_MUSIC;
	const grants: string[] = [];
	let mediaPath: string | undefined;
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.addCookies([{ name: fixtureCookie, value: 'synthetic-listener', url: origin, httpOnly: true }]);
	await page.route(`${origin}/v1/me/likes/session`, async (route) => {
		if (!isListener(await route.request().headerValue('cookie'))) return route.fulfill({ status: 401 });
		return route.fulfill({ json: { session_binding: binding } });
	});
	await page.route(`${origin}${library.api}`, async (route) => {
		if (!isListener(await route.request().headerValue('cookie'))) return route.fulfill({ status: 401 });
		return route.fulfill({ headers: { 'x-nntune-session-binding': binding }, json: catalogue });
	});
	await page.route(`${origin}${contract.plays}`, async (route) => {
		const call = route.request();
		const { track_id, session_id, play_id } = call.postDataJSON();
		grants.push(track_id);
		if (!isListener(await call.headerValue('cookie')) || call.method() !== 'POST' || track_id !== selected.id ||
			!/^[0-9a-f-]{36}$/.test(session_id) || play_id !== undefined ||
			await call.headerValue('x-nntune-browser-playback') !== '1' ||
			await call.headerValue('x-nntune-session-binding') !== binding) return route.fulfill({ status: 400 });
		mediaPath = `${contract.plays}/media/${track_id}/${session_id}/${playId}`;
		return route.fulfill({ json: {
			trackId: track_id, playbackSessionId: session_id, sessionBinding: binding, playId, durationMs: selected.duration_ms
		} });
	});
	await page.route(`${origin}${contract.plays}/media/**`, async (route) => {
		const call = route.request();
		if (!mediaPath || call.url() !== origin + mediaPath || !isListener(await call.headerValue('cookie'))) {
			return route.fulfill({ status: 404 });
		}
		return serveFlac(route, tone.body);
	});

	const rows = page.getByTestId(library.item);
	const queue = page.getByTestId(contract.queueItem);
	const active = page.locator(contract.currentQueueItem);
	const player = page.getByRole('region', { name: 'Player', exact: true });
	const audio = page.getByTestId(contract.audio);
	const seek = page.getByRole('slider', { name: 'Seek', exact: true });
	const feedback = page.getByTestId('player-seek-feedback');
	const assertQueue = async () => {
		await expect.poll(() => queue.evaluateAll((items, attr) => items.map((item) => item.getAttribute(attr)), contract.queueId))
			.toEqual([uploadedId, selected.id, companionId]);
		await expect(active).toHaveAttribute(contract.queueId, selected.id);
	};

	await page.goto(origin + library.path);
	for (const { id } of catalogue) {
		await rows.and(page.locator(`[data-id="${id}"]`)).locator(library.select).click();
	}
	await page.getByRole('button', { name: 'Move Selected Tone up', exact: true }).click();
	await page.getByRole('button', { name: 'Select Selected Tone', exact: true }).click();
	await assertQueue();
	await expect(audio).toHaveCount(0);
	await player.getByRole('button', { name: 'Play', exact: true }).click();
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0.2)).toBe(true);
	const authorizedMediaPath = mediaPath!;
	await player.getByRole('button', { name: 'Pause', exact: true }).click();
	await waitForPaused(audio, true, 5_000, 'Player did not pause');
	await expect(seek).toBeEnabled();
	await seek.press('Home');
	await expect(seek).toHaveAttribute('aria-valuetext', '0:00 of 0:14');
	await seek.press('PageUp');
	await expect(seek).toHaveAttribute('aria-valuetext', '0:01 of 0:14');
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => node.seeking)).toBe(false);

	const native = (await audio.elementHandle())!;
	const coldStartEvents = ['play', 'loadstart', 'emptied'];
	const start = await native.evaluate((node: HTMLAudioElement, events) => {
		for (const event of events) node.addEventListener(event, () => { node.dataset.playbackLifecycle = event; });
		return node.currentTime;
	}, coldStartEvents);
	expect(start).toBeCloseTo(1.4, 2);
	const assertPlayback = async (position: number, clock: string) => {
		await expect(audio).toHaveCount(1);
		await expect(audio).toHaveAttribute('src', authorizedMediaPath);
		await expect(player.getByTestId('library-now-playing')).toHaveText(selected.title);
		await expect(seek).toHaveAttribute('aria-valuetext', `${clock} of 0:14`);
		await expect.poll(() => native.evaluate((node: HTMLAudioElement) => node.seeking)).toBe(false);
		expect(await native.evaluate((node: HTMLAudioElement) => ({
			sameNode: node === document.querySelector('[data-testid="audio-player"]'),
			paused: node.paused,
			lifecycle: node.dataset.playbackLifecycle
		}))).toEqual({ sameNode: true, paused: true, lifecycle: undefined });
		await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => node.currentTime)).toBeCloseTo(position, 2);
	};

	await page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true }).click();
	await expect(page).toHaveURL(origin + '/home');
	await expect(page.getByRole('heading', { level: 1, name: /^Good (morning|afternoon|evening)$/ })).toBeVisible();
	await expect(queue).toHaveCount(0);
	await assertPlayback(start, '0:01');
	await player.getByRole('button', { name: 'Forward 10 seconds', exact: true }).click();
	await expect(feedback).toHaveAttribute('aria-live', 'polite');
	await expect(feedback).toHaveText('Forward 10 seconds, now at 0:11.');
	await assertPlayback(start + 10, '0:11');

	await page.goBack();
	await expect(page).toHaveURL(origin + library.path);
	await expect(rows).toHaveCount(catalogue.length);
	await assertQueue();
	await assertPlayback(start + 10, '0:11');
	await player.getByRole('button', { name: 'Back 10 seconds', exact: true }).click();
	await expect(feedback).toHaveText('Back 10 seconds, now at 0:01.');
	await assertPlayback(start, '0:01');

	// Play events are queued. Use that clock sample for advancement, and watch
	// for seeks or reloads from the settled paused position through resume.
	const resume = await native.evaluateHandle((node: HTMLAudioElement) => {
		const observed = { playEventTime: null as number | null, minimumTime: node.currentTime, positionChanges: [] as string[] };
		const sample = () => { observed.minimumTime = Math.min(observed.minimumTime, node.currentTime); };
		node.addEventListener('play', () => {
			observed.playEventTime = node.currentTime;
			sample();
		}, { once: true });
		for (const event of ['seeking', 'emptied', 'loadstart']) {
			node.addEventListener(event, () => { observed.positionChanges.push(event); });
		}
		for (const event of ['playing', 'timeupdate']) node.addEventListener(event, sample);
		return observed;
	});
	await player.getByRole('button', { name: 'Play', exact: true }).click();
	await expect.poll(() => native.evaluate((node: HTMLAudioElement, { playEventTime }) =>
		playEventTime !== null && !node.paused && !node.seeking && node.currentTime > playEventTime + 0.2, resume), {
		message: 'Native playback should advance after Play'
	}).toBe(true);
	const { minimumTime, positionChanges } = await resume.jsonValue();
	expect(positionChanges, 'Resume should play without seeking or reloading').toEqual([]);
	expect(minimumTime, 'Native playback should stay at or beyond the seek target').toBeGreaterThanOrEqual(start - 0.05);
	await assertQueue();
	await expect(player.getByTestId('library-now-playing')).toHaveText(selected.title);
	await expect(audio).toHaveCount(1);
	expect(await audio.evaluate((node: HTMLAudioElement, original) => ({
		sameNode: node === original,
		source: node.currentSrc,
		error: node.error?.code ?? null
	}), native)).toEqual({ sameNode: true, source: origin + authorizedMediaPath, error: null });
	expect(grants, 'Resume should reuse the original playback grant').toEqual([selected.id]);
});

test('invited playback grants the next track on natural end and stops at the queue tail', async ({ page, context, origin }) => {
	const tones = privateStagingAudio();
	const first = {
		id: uploadedId, title: 'First Tone', duration_ms: 14_000,
		playId: `private_browser_${'a'.repeat(22)}`,
		body: tones.find(({ file }) => file === 'tone-a.flac')!.body
	};
	const last = {
		id: companionId, title: 'Second Tone', duration_ms: 14_000,
		playId: `private_browser_${'b'.repeat(22)}`,
		body: tones.find(({ file }) => file === 'tone-b.flac')!.body
	};
	const tracks = [first, last];
	const { library, player: contract } = PRIVATE_MUSIC;
	const grantUrl = origin + contract.plays;
	const mediaPath = (track: Pick<typeof first, 'id' | 'playId'>, tab: string) =>
		`${contract.plays}/media/${track.id}/${tab}/${track.playId}`;
	const grants: Request[] = [];
	let media: { path: string; body: Buffer } | undefined;
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.addCookies([{ name: fixtureCookie, value: 'synthetic-listener', url: origin, httpOnly: true }]);
	await page.route(`${origin}/v1/me/likes/session`, async (route) => {
		if (!isListener(await route.request().headerValue('cookie'))) return route.fulfill({ status: 401 });
		return route.fulfill({ json: { session_binding: binding } });
	});
	await page.route(origin + library.api, async (route) => {
		if (!isListener(await route.request().headerValue('cookie'))) return route.fulfill({ status: 401 });
		return route.fulfill({
			headers: { 'x-nntune-session-binding': binding },
			json: tracks.map(({ id, title, duration_ms }) => ({ id, title, duration_ms }))
		});
	});
	page.on('request', (request) => {
		if (request.url() === grantUrl) grants.push(request);
	});
	await page.route(grantUrl, async (route) => {
		const call = route.request();
		if (call.method() !== 'POST' || !isListener(await call.headerValue('cookie')) ||
			await call.headerValue('x-nntune-browser-playback') !== '1' ||
			await call.headerValue('x-nntune-session-binding') !== binding) return route.fulfill({ status: 400 });
		const { track_id, session_id, play_id } = call.postDataJSON() ?? {};
		const track = tracks.find(({ id }) => id === track_id);
		if (!track || typeof session_id !== 'string' || !/^[0-9a-f-]{36}$/.test(session_id) ||
			play_id !== undefined) return route.fulfill({ status: 400 });
		media = { path: mediaPath(track, session_id), body: track.body };
		return route.fulfill({ json: {
			trackId: track.id, playbackSessionId: session_id, sessionBinding: binding,
			playId: track.playId, durationMs: track.duration_ms
		} });
	});
	await page.route(`${grantUrl}/media/**`, async (route) => {
		const call = route.request();
		const cookie = await call.headerValue('cookie');
		if (!media || call.url() !== origin + media.path || !isListener(cookie)) return route.fulfill({ status: 404 });
		return serveFlac(route, media.body);
	});

	const rows = page.getByTestId(library.item);
	const active = page.locator(contract.currentQueueItem);
	const player = page.getByRole('region', { name: 'Player', exact: true });
	const play = player.getByRole('button', { name: 'Play', exact: true });
	const audio = page.getByTestId(contract.audio);
	const finish = async (path: string) => {
		await expect(audio).toHaveAttribute('src', path);
		await expect.poll(() => audio.evaluate((node: HTMLAudioElement) =>
			!node.paused && node.currentTime > 0.2 && Number.isFinite(node.duration) && node.seekable.length > 0
		)).toBe(true);
		// Shorten the wait while still letting Chromium play through to its own ended event.
		const end = await audio.evaluate((node: HTMLAudioElement) => new Promise<{ trusted: boolean; at: number }>((resolve) => {
			node.addEventListener('ended', (event) => resolve({ trusted: event.isTrusted, at: event.timeStamp }), { once: true });
			node.currentTime = node.duration - 2;
		}));
		expect(end.trusted).toBe(true);
		return end.at;
	};

	await page.goto(origin + library.path);
	for (const { id } of tracks) {
		await rows.and(page.locator(`[${library.id}="${id}"]`)).locator(library.select).click();
	}
	await expect(active).toHaveAttribute(contract.queueId, first.id);
	await expect(page.getByTestId('player-repeat')).toHaveValue('off');
	await expect(audio).toHaveCount(0);
	expect(grants).toHaveLength(0);
	// Count native play calls even if a replay reuses the grant and is immediately paused.
	const playCalls = await page.evaluateHandle(() => {
		const sources: (string | null)[] = [];
		const nativePlay = HTMLMediaElement.prototype.play;
		HTMLMediaElement.prototype.play = function (this: HTMLMediaElement) {
			if (this instanceof HTMLAudioElement) sources.push(this.getAttribute('src'));
			return nativePlay.call(this);
		};
		return sources;
	});
	const firstGrant = page.waitForRequest(grantUrl);
	await play.click();
	const tab: string = (await firstGrant).postDataJSON().session_id;
	const firstEndedAt = await finish(mediaPath(first, tab));

	await expect(active).toHaveAttribute(contract.queueId, last.id);
	await expect(player.getByTestId('library-now-playing')).toHaveText(last.title);
	await finish(mediaPath(last, tab));
	await expect(play).toBeEnabled();
	// Let the ended handler and the resulting render settle before checking the request log.
	await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
	expect(await playCalls.jsonValue(), 'native playback starts only once for each queued track')
		.toEqual([mediaPath(first, tab), mediaPath(last, tab)]);
	await expect(active).toHaveAttribute(contract.queueId, last.id);
	await expect(audio).toHaveAttribute('src', mediaPath(last, tab));
	await expect(audio).toHaveJSProperty('ended', true);
	await expect(audio).toHaveJSProperty('paused', true);
	expect(grants.map((request) => request.postDataJSON())).toEqual([
		{ track_id: first.id, session_id: tab },
		{ track_id: last.id, session_id: tab, auto_advance: true }
	]);
	// Compare fetch starts and the native ended event on the same browser clock.
	const grantStarts = await page.evaluate((url) =>
		performance.getEntriesByName(url, 'resource').map((entry) => entry.startTime), grantUrl);
	expect(grantStarts).toHaveLength(2);
	expect(grantStarts[1], 'the next grant must start after the first track ends')
		.toBeGreaterThanOrEqual(firstEndedAt);
});
