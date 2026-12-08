import { fileURLToPath } from 'node:url';
import { expect, test as base, type Page, type Request, type Route } from '@playwright/test';
import { preview } from 'vite';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';

const fixtureCookie = 'private_music_fixture_session';
const listener = `${fixtureCookie}=synthetic-listener`;
const binding = 'A'.repeat(43);
const { library, player: contract } = PRIVATE_MUSIC;

const isListener = (cookie: string | null) => cookie?.split('; ').includes(listener);

function serveFlac(route: Route, body: Buffer) {
	const range = /^bytes=(\d+)-(\d*)$/.exec(route.request().headers()['range'] ?? '');
	const start = range ? Number(range[1]) : 0;
	const end = range?.[2] ? Math.min(Number(range[2]), body.length - 1) : body.length - 1;
	if (start > end) return route.fulfill({ status: 416, headers: { 'content-range': `bytes */${body.length}` } });
	return route.fulfill({
		status: range ? 206 : 200, contentType: 'audio/flac', body: body.subarray(start, end + 1),
		headers: { 'accept-ranges': 'bytes', ...(range && { 'content-range': `bytes ${start}-${end}/${body.length}` }) }
	});
}

const test = base.extend<{ origin: string }>({
	origin: async ({}, use) => {
		// Arm private browser playback only for the loopback browser-fixtures build.
		const previous = process.env['PUBLIC_BROWSER_PLAYBACK'];
		process.env['PUBLIC_BROWSER_PLAYBACK'] = '1';
		const server = await preview({
			root: fileURLToPath(new URL('../', import.meta.url)), mode: 'browser-fixtures',
			preview: { host: '127.0.0.1', port: 0 }
		}).finally(() => {
			if (previous === undefined) delete process.env['PUBLIC_BROWSER_PLAYBACK'];
			else process.env['PUBLIC_BROWSER_PLAYBACK'] = previous;
		});
		try {
			const address = server.httpServer.address();
			if (!address || typeof address === 'string') throw new Error('Missing private fixture TCP address');
			await use(`http://127.0.0.1:${address.port}`);
		} finally {
			await server.close();
		}
	}
});

test.use({ serviceWorkers: 'block' });

async function openInvitedQueue(page: Page, origin: string) {
	const context = page.context();
	const tones = privateStagingAudio();
	const toneA = tones.find(({ file }) => file === 'tone-a.flac')!.body;
	const toneB = tones.find(({ file }) => file === 'tone-b.flac')!.body;
	const first = {
		id: '00000000-0000-4000-8000-000000000001', title: 'Playing Tone', duration_ms: 14_000,
		playId: `private_browser_${'a'.repeat(22)}`, body: toneA
	};
	const upcoming = {
		id: '00000000-0000-4000-8000-000000000002', title: 'Upcoming Tone', duration_ms: 14_000,
		playId: `private_browser_${'b'.repeat(22)}`, body: toneA
	};
	const later = {
		id: '00000000-0000-4000-8000-000000000003', title: 'Surviving Tone', duration_ms: 14_000,
		playId: `private_browser_${'c'.repeat(22)}`, body: toneB
	};
	const tracks = [first, upcoming, later];
	const grantUrl = origin + contract.plays;
	const mediaPath = (track: Pick<typeof first, 'id' | 'playId'>, tab: string) =>
		`${contract.plays}/media/${track.id}/${tab}/${track.playId}`;
	const grants: Request[] = [];
	const media = new Map<string, Buffer>();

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
		if (new URL(request.url()).pathname === contract.plays) grants.push(request);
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
		media.set(origin + mediaPath(track, session_id), track.body);
		return route.fulfill({ json: {
			trackId: track.id, playbackSessionId: session_id, sessionBinding: binding,
			playId: track.playId, durationMs: track.duration_ms
		} });
	});
	await page.route(`${grantUrl}/media/**`, async (route) => {
		const call = route.request();
		const body = media.get(call.url());
		if (!body || !isListener(await call.headerValue('cookie'))) return route.fulfill({ status: 404 });
		return serveFlac(route, body);
	});

	const rows = page.getByTestId(library.item);
	const queue = page.getByTestId(contract.queueItem);
	const active = page.locator(contract.currentQueueItem);
	const audio = page.getByTestId(contract.audio);
	const player = page.getByRole('region', { name: 'Player', exact: true });
	const assertQueue = async (ids: string[]) => {
		await expect.poll(() => queue.evaluateAll((items, attr) => items.map((item) => item.getAttribute(attr)), contract.queueId))
			.toEqual(ids);
	};

	await page.goto(origin + library.path);
	for (const { id } of tracks) {
		await rows.and(page.locator(`[${library.id}="${id}"]`)).locator(library.select).click();
	}
	await assertQueue([first.id, upcoming.id, later.id]);
	await expect(active).toHaveAttribute(contract.queueId, first.id);
	await expect(audio).toHaveCount(0);
	expect(grants).toHaveLength(0);

	const firstGrant = page.waitForRequest(grantUrl);
	await player.getByRole('button', { name: 'Play', exact: true }).click();
	const tab: string = (await firstGrant).postDataJSON().session_id;
	const firstSource = mediaPath(first, tab);
	await expect(audio).toHaveAttribute('src', firstSource);
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0.2)).toBe(true);
	return {
		first, upcoming, later, grantUrl, grants, mediaPath, tab, firstSource,
		queue, active, audio, player, assertQueue
	};
}

test('removing the upcoming private track preserves the playing receipt and skips it on natural end', async ({ page, origin }) => {
	const { first, upcoming: removed, later: survivor, grantUrl, grants, mediaPath, tab, firstSource, queue, active, audio, player, assertQueue } =
		await openInvitedQueue(page, origin);
	const removedRow = queue.and(page.locator(`[${contract.queueId}="${removed.id}"]`));
	const survivorRow = queue.and(page.locator(`[${contract.queueId}="${survivor.id}"]`));
	const remove = removedRow.getByRole('button', { name: `Remove ${removed.title} from queue`, exact: true });
	const survivorRemove = survivorRow.getByRole('button', { name: `Remove ${survivor.title} from queue`, exact: true });
	await removedRow.getByRole('button', { name: `Play ${removed.title} next`, exact: true }).focus();
	await page.keyboard.press('Tab');
	await expect(remove).toBeFocused();

	const currentAudio = await audio.elementHandle();
	const beforeRemoval = await currentAudio.evaluate((node: HTMLAudioElement) => {
		const interruptions: string[] = [];
		for (const type of ['emptied', 'loadstart', 'seeking']) {
			node.addEventListener(type, () => interruptions.push(type));
		}
		node.addEventListener('ended', (event) => {
			node.dataset.fixtureCompletion = JSON.stringify({
				trusted: event.isTrusted, source: node.currentSrc, interruptions, at: event.timeStamp
			});
		}, { once: true });
		return node.currentTime;
	});
	await page.keyboard.press('Enter');
	await assertQueue([first.id, survivor.id]);
	await expect(survivorRemove).toBeVisible();
	await expect(survivorRemove).toBeEnabled();
	await expect(survivorRemove).toBeFocused();
	await page.keyboard.press('Tab');
	await expect(survivorRow.getByRole('button', { name: `Select ${survivor.title}`, exact: true })).toBeFocused();
	await page.keyboard.press('Shift+Tab');
	await expect(survivorRemove).toBeFocused();
	await expect(active).toHaveAttribute(contract.queueId, first.id);
	await expect(audio).toHaveAttribute('src', firstSource);
	await expect.poll(() => currentAudio.evaluate((node: HTMLAudioElement, before) => ({
		connected: node.isConnected, source: node.currentSrc,
		advancing: !node.paused && !node.ended && node.currentTime > before + 0.1
	}), beforeRemoval)).toEqual({ connected: true, source: origin + firstSource, advancing: true });
	expect(grants.map((request) => request.postDataJSON())).toEqual([{ track_id: first.id, session_id: tab }]);

	// Let Chromium play the first FLAC all the way to its own ended event.
	await expect(active).toHaveAttribute(contract.queueId, survivor.id, { timeout: 18_000 });
	await expect(player.getByTestId('library-now-playing')).toHaveText(survivor.title);
	await expect(audio).toHaveAttribute('src', mediaPath(survivor, tab));
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0.2)).toBe(true);
	const completion = await currentAudio.evaluate((node: HTMLAudioElement) =>
		JSON.parse(node.dataset.fixtureCompletion ?? 'null'));
	expect(completion).toMatchObject({ trusted: true, source: origin + firstSource, interruptions: [] });
	expect(grants.map((request) => request.postDataJSON())).toEqual([
		{ track_id: first.id, session_id: tab },
		{ track_id: survivor.id, session_id: tab, auto_advance: true }
	]);
	// Grant fetch starts and the native event use the same browser clock.
	const grantStarts = await page.evaluate((url) =>
		performance.getEntriesByName(url, 'resource').map((entry) => entry.startTime), grantUrl);
	expect(grantStarts).toHaveLength(2);
	expect(grantStarts[1]).toBeGreaterThanOrEqual(completion.at);
});

test('Next plays the reordered private successor with a fresh grant', async ({ page, origin }) => {
	const { first, upcoming, later, grantUrl, grants, mediaPath, tab, firstSource, queue, active, audio, player, assertQueue } =
		await openInvitedQueue(page, origin);
	const nowPlaying = player.getByTestId('library-now-playing');
	const next = page.getByTestId(contract.next);
	// The click and grant fetch use the same browser clock.
	const nextClick = await next.evaluateHandle((button) => {
		const click = { at: 0 };
		button.addEventListener('click', (event) => { click.at = event.timeStamp; }, { capture: true, once: true });
		return click;
	});
	const continuity = await audio.evaluateHandle((node: HTMLAudioElement) => {
		const interruptions: string[] = [];
		for (const type of ['pause', 'emptied', 'loadstart', 'seeking', 'ended']) {
			node.addEventListener(type, () => interruptions.push(type));
		}
		return { node, position: node.currentTime, interruptions };
	});
	await queue.and(page.locator(`[${contract.queueId}="${later.id}"]`))
		.getByRole('button', { name: `Move ${later.title} up`, exact: true }).click();
	const reordered = [first.id, later.id, upcoming.id];
	await assertQueue(reordered);
	await expect(queue.filter({ visible: true })).toHaveCount(reordered.length);
	await expect(active).toHaveAttribute(contract.queueId, first.id);
	await expect(nowPlaying).toHaveText(first.title);
	await expect(audio).toHaveAttribute('src', firstSource);
	await expect.poll(() => continuity.evaluate(({ node, position, interruptions }) => ({
		connected: node.isConnected,
		source: node.currentSrc,
		advancing: !node.paused && !node.ended && !node.error && node.currentTime > position + 0.1,
		interruptions
	}))).toEqual({ connected: true, source: origin + firstSource, advancing: true, interruptions: [] });
	const initialGrant = { track_id: first.id, session_id: tab };
	expect(grants.map((request) => request.postDataJSON())).toEqual([initialGrant]);

	await next.click();
	await expect(active).toHaveAttribute(contract.queueId, later.id);
	await expect(nowPlaying).toHaveText(later.title);
	const nextSource = mediaPath(later, tab);
	await expect(audio).toHaveAttribute('src', nextSource);
	await expect.poll(() => audio.evaluate((node: HTMLAudioElement, source) =>
		node.currentSrc === source && !node.paused && !node.ended && !node.error && node.currentTime > 0.2,
		origin + nextSource)).toBe(true);
	await assertQueue(reordered);
	expect(await continuity.evaluate(({ interruptions }) => interruptions)).not.toContain('ended');
	expect(grants.map((request) => request.postDataJSON())).toEqual([
		initialGrant, { track_id: later.id, session_id: tab }
	]);
	const { at } = await nextClick.jsonValue();
	const grantStarts = await page.evaluate((url) =>
		performance.getEntriesByName(url, 'resource').map((entry) => entry.startTime), grantUrl);
	expect(grantStarts).toHaveLength(2);
	expect(at).toBeGreaterThan(0);
	expect(grantStarts[1]).toBeGreaterThanOrEqual(at);
});

test('keyboard moves to the queue boundary keep focus on the moved track during playback and pause', async ({ page, origin }) => {
	const { first, upcoming, later, grants, tab, firstSource, queue, active, audio, player, assertQueue } =
		await openInvitedQueue(page, origin);
	const move = (track: typeof first, direction: 'up' | 'down' | 'to top' | 'to bottom') => queue
		.and(page.locator(`[${contract.queueId}="${track.id}"]`))
		.getByRole('button', { name: `Move ${track.title} ${direction}`, exact: true });
	const status = page.getByRole('status').and(page.getByTestId('queue-announcement'));
	const playback = await audio.evaluateHandle((node: HTMLAudioElement) => {
		const interruptions: string[] = [];
		for (const type of ['play', 'pause', 'emptied', 'loadstart', 'seeking', 'ended']) {
			node.addEventListener(type, () => interruptions.push(type));
		}
		return { node, position: node.currentTime, interruptions };
	});

	await move(first, 'down').focus();
	await page.keyboard.press('Tab');
	await expect(move(first, 'to bottom')).toBeFocused();
	await page.keyboard.press('Enter');
	await assertQueue([upcoming.id, later.id, first.id]);
	await expect(status).toHaveText(`${first.title} moved to 3 of 3`);
	await expect(move(first, 'to bottom')).toBeDisabled();
	await expect(move(first, 'up')).toBeFocused();
	await expect(active).toHaveAttribute(contract.queueId, first.id);
	await expect.poll(() => playback.evaluate(({ node, position, interruptions }) => ({
		connected: node.isConnected,
		source: node.currentSrc,
		advancing: !node.paused && !node.ended && !node.error && node.currentTime > position + 0.1,
		interruptions
	}))).toEqual({ connected: true, source: origin + firstSource, advancing: true, interruptions: [] });

	await player.getByRole('button', { name: 'Pause', exact: true }).click();
	await expect.poll(() => playback.evaluate(({ node, interruptions }) =>
		node.paused && interruptions.length === 1 && interruptions[0] === 'pause')).toBe(true);
	const pausedAt = await playback.evaluate(({ node }) => node.currentTime);
	await move(later, 'up').focus();
	await expect(move(later, 'up')).toBeFocused();
	await page.keyboard.press('Space');
	await assertQueue([later.id, upcoming.id, first.id]);
	await expect(status).toHaveText(`${later.title} moved to 1 of 3`);
	await expect(move(later, 'up')).toBeDisabled();
	await expect(move(later, 'down')).toBeFocused();

	await move(first, 'up').focus();
	await page.keyboard.press('Tab');
	await expect(move(first, 'to top')).toBeFocused();
	await page.keyboard.press('Enter');
	await assertQueue([first.id, later.id, upcoming.id]);
	await expect(status).toHaveText(`${first.title} moved to 1 of 3`);
	await expect(move(first, 'to top')).toBeDisabled();
	await expect(move(first, 'down')).toBeFocused();
	await expect(active).toHaveAttribute(contract.queueId, first.id);
	await expect(player.getByTestId('library-now-playing')).toHaveText(first.title);
	await expect(player.getByRole('button', { name: 'Play', exact: true })).toBeVisible();
	expect(await playback.evaluate(({ node, interruptions }) => ({
		connected: node.isConnected, source: node.currentSrc, paused: node.paused,
		position: node.currentTime, interruptions
	}))).toEqual({ connected: true, source: origin + firstSource, paused: true, position: pausedAt, interruptions: ['pause'] });
	expect(grants.map((request) => request.postDataJSON())).toEqual([{ track_id: first.id, session_id: tab }]);
});
