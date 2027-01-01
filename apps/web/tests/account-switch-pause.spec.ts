import { expect, type BrowserContext, type Page } from '@playwright/test';
import { serveRangedAudio, test } from './helpers/private-music-fixture.js';

type Who = 'A' | 'B';
const album = 'cccccccc-0000-4000-8000-000000000001';
const songs = (list: 'Album' | 'Daylist') => [1, 2].map((n) => {
	const mbid = `dddddddd-000${list === 'Album' ? 1 : 2}-4000-8000-00000000000${n}`;
	return { mbid, track_id: mbid, title: `${list} Song ${n}`, artist: 'Band', artist_mbid: null, release_mbid: null, release: null, year: 2025, duration_ms: 60_000, art_url: null, available: true };
});
const binding = (who: Who) => `${who.repeat(42)}A`;

/** A minute of silence: 8-bit mono PCM at 8 kHz, whose midpoint is 0x80. */
function silence() {
	const size = 8_000 * 60, header = Buffer.alloc(44);
	header.write('RIFF', 0);
	header.writeUInt32LE(36 + size, 4);
	header.write('WAVEfmt ', 8);
	header.writeUInt32LE(16, 16);
	header.writeUInt16LE(1, 20);
	header.writeUInt16LE(1, 22);
	header.writeUInt32LE(8_000, 24);
	header.writeUInt32LE(8_000, 28);
	header.writeUInt16LE(1, 32);
	header.writeUInt16LE(8, 34);
	header.write('data', 36);
	header.writeUInt32LE(size, 40);
	return Buffer.concat([header, Buffer.alloc(size, 0x80)]);
}

/** One browser, one cookie: every reply is for whoever is signed in when the request leaves. */
async function serve(context: BrowserContext, origin: string) {
	const plays: string[] = [];
	const owners = new Map<string, Who>();
	const audio = silence();
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.route((url) => url.origin === origin && url.pathname.startsWith('/v1/'), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url());
		if (pathname === '/v1/auth/magic/finish') {
			const { token } = request.postDataJSON();
			return route.fulfill({ headers: { 'set-cookie': `sid=${token}; Path=/; HttpOnly; SameSite=Lax` }, json: { ok: true, email: `${token}@example.test` } });
		}
		const who = /(?:^|; )sid=([AB])/.exec(await request.headerValue('cookie') ?? '')?.[1] as Who | undefined;
		if (!who) return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'x', retryable: false } });
		if (pathname.startsWith('/v1/plays/media/')) return serveRangedAudio(route, audio, 'audio/wav');
		if (pathname === '/v1/me/likes/session') return route.fulfill({ json: { session_binding: binding(who), items: [] } });
		if (pathname === '/v1/me/hidden') return route.fulfill({ json: { tracks: [], artists: [] } });
		if (pathname === '/v1/me/daylist') return route.fulfill({ json: { slot: '2026-01-01-morning', part: 'morning', title: 'Thursday morning', subtitle: `For ${who}`, tracks: songs('Daylist'), reason: null } });
		if (pathname === `/v1/release-groups/${album}`) return route.fulfill({ json: { album: { mbid: album, title: 'Shared Album', type: 'Album', year: 2025, artist: 'Band', artist_mbid: null, release_mbid: null, art_url: null }, tracks: songs('Album'), versions: [] } });
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId, play_id: resumed, check } = request.postDataJSON();
			// As the API does: a question starts nothing, and a listener's own play goes on under its id.
			if (check) return route.fulfill({ json: { turnstile: null, playing: false } });
			const own = owners.get(resumed) === who;
			if (!own) plays.push(`${who} ${[...songs('Album'), ...songs('Daylist')].find(({ mbid }) => mbid === trackId)?.title}`);
			if (resumed && !own) return route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } });
			const playId = resumed ?? `play_${plays.length}`;
			owners.set(playId, who);
			return route.fulfill({ json: { sessionBinding: binding(who), playbackSessionId, trackId, playId, durationMs: 60_000 } });
		}
		return route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } });
	});
	return plays;
}

async function signIn(page: Page, origin: string, who: Who) {
	await page.goto(`${origin}/auth/magic?token=${who}`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library');
}

/** Follows a link inside the app, so the tab keeps its player. */
async function follow(page: Page, path: string) {
	await page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		document.body.append(link);
		link.click();
		link.remove();
	}, path);
	await page.waitForURL(`**${path}`);
}

/** Every element that was ever told to play, even one that has left the page. */
const watchAudio = (page: Page) => page.addInitScript(() => {
	const heard = new Set<HTMLMediaElement>();
	Object.assign(globalThis, { heard });
	const { play } = HTMLMediaElement.prototype;
	HTMLMediaElement.prototype.play = function () { heard.add(this); return play.call(this); };
});
const sounding = (page: Page) => page.evaluate(() =>
	[...(globalThis as unknown as { heard: Set<HTMLMediaElement> }).heard].filter((audio) => !audio.paused && !audio.ended).length);
const position = (page: Page) => page.evaluate(() =>
	Math.max(...[...(globalThis as unknown as { heard: Set<HTMLMediaElement> }).heard].map((audio) => audio.currentTime)));

/** The songs the browser can still put behind its system controls, and resume by itself when the page has no Play handler. */
const loaded = (page: Page) => page.evaluate(() =>
	[...(globalThis as unknown as { heard: Set<HTMLMediaElement> }).heard].filter((audio) => audio.readyState > 0).length);

/** Keeps each action the page gave the system, even one it later took back: the system may have already called it. */
const watchSystemControls = (page: Page) => page.addInitScript(() => {
	const given = new Map<string, MediaSessionActionHandler>(), live = new Set<string>();
	Object.assign(globalThis, { given, live });
	const register = navigator.mediaSession.setActionHandler.bind(navigator.mediaSession);
	navigator.mediaSession.setActionHandler = (action, handler) => {
		register(action, handler);
		if (handler) given.set(action, handler);
		live[handler ? 'add' : 'delete'](action);
	};
});
const system = (page: Page, action: MediaSessionAction) => page.evaluate((name) =>
	(globalThis as unknown as { given: Map<string, MediaSessionActionHandler> }).given.get(name)!({ action: name }), action);
const systemControls = (page: Page) => page.evaluate(() => ({
	song: navigator.mediaSession.metadata?.title ?? null,
	actions: [...(globalThis as unknown as { live: Set<string> }).live].sort()
}));
const missSwitches = (page: Page) => page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));

const bar = (page: Page) => page.getByTestId('player-play-pause').first();
const albumButton = (page: Page) => page.getByRole('main').getByRole('button', { name: /^(Pause|Play Shared Album)$/ });
const queued = async (page: Page) => {
	const toggle = page.locator('#nt-player-queue');
	if (await toggle.getAttribute('aria-pressed') !== 'true') await toggle.click();
	// The panel names the current song more than once.
	return [...new Set((await page.locator('.queue-panel').innerText()).match(/(Album|Daylist) Song \d/g) ?? [])];
};
const titles = (list: Parameters<typeof songs>[0]) => songs(list).map(({ title }) => title);

test.use({ viewport: { width: 1440, height: 900 } });

async function playAlbumAsA(context: BrowserContext, page: Page, origin: string, missed: boolean) {
	const plays = await serve(context, origin);
	await watchAudio(page);
	await watchSystemControls(page);
	if (missed) await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/album/${album}`);
	await albumButton(page).click();
	await expect.poll(() => sounding(page)).toBe(1);
	await expect(bar(page)).toHaveAccessibleName('Pause');
	await expect(albumButton(page)).toHaveAccessibleName('Pause');
	return plays;
}

async function signInFromAnotherTab(context: BrowserContext, origin: string, path?: string) {
	const other = await context.newPage();
	await signIn(other, origin, 'B');
	if (path) {
		await other.goto(origin + path);
		await expect(albumButton(other)).toHaveAccessibleName('Play Shared Album');
	}
	await other.close();
}

/** B's own choice plays alone, and nothing of A's plays under B. */
async function playDaylistAsB(page: Page, plays: string[]) {
	await follow(page, '/daylist');
	await page.getByRole('main').getByRole('button', { name: 'Play Thursday morning', exact: true }).click();
	await expect.poll(() => plays).toEqual(['A Album Song 1', 'B Daylist Song 1']);
	await expect.poll(() => sounding(page)).toBe(1);
	await expect.poll(() => queued(page).catch(() => [])).toEqual(titles('Daylist'));
}

const press = (button: typeof bar) => (page: Page) => button(page).click();
const ask = (action: MediaSessionAction) => (page: Page) => system(page, action);
const controls = {
	'player bar': { pause: press(bar), play: press(bar), stalePlay: press(bar) },
	'album button': { pause: press(albumButton), play: press(albumButton), stalePlay: press(bar) },
	'system controls': { pause: ask('pause'), play: ask('play'), stalePlay: ask('play') }
};

for (const [control, { pause, play, stalePlay }] of Object.entries(controls)) {
	for (const path of [undefined, `/album/${album}`]) {
		test(`Pause in the ${control} stops the earlier listener's song after a missed account switch${path ? ' and the new listener opens its album' : ''}`, async ({ context, page, origin }) => {
			const plays = await playAlbumAsA(context, page, origin, true);
			await signInFromAnotherTab(context, origin, path);
			expect(await sounding(page)).toBe(1);

			await pause(page);
			await expect.poll(() => sounding(page)).toBe(0);
			await expect(bar(page)).toHaveAccessibleName('Play');
			await expect(albumButton(page)).toHaveAccessibleName('Play Shared Album');

			const stopped = await position(page);
			await stalePlay(page);
			await page.waitForTimeout(500);
			expect(await sounding(page)).toBe(0);
			expect(await position(page)).toBe(stopped);
			await expect(bar(page)).toHaveAccessibleName('Play');
			await expect(albumButton(page)).toHaveAccessibleName('Play Shared Album');
			expect(plays).toEqual(['A Album Song 1']);
			await playDaylistAsB(page, plays);
		});
	}

	test(`Pause and Play in the ${control} keep one listener's song and queue`, async ({ context, page, origin }) => {
		const plays = await playAlbumAsA(context, page, origin, false);
		await pause(page);
		await expect.poll(() => sounding(page)).toBe(0);
		await expect(bar(page)).toHaveAccessibleName('Play');
		await expect(albumButton(page)).toHaveAccessibleName('Play Shared Album');

		const stopped = await position(page);
		await play(page);
		await expect.poll(() => sounding(page)).toBe(1);
		await expect.poll(() => position(page)).toBeGreaterThan(stopped);
		await expect(bar(page)).toHaveAccessibleName('Pause');
		expect(await queued(page)).toEqual(titles('Album'));
		expect(plays).toEqual(['A Album Song 1']);
	});
}

for (const how of ['the switch is heard', 'the tab that missed it opens another page'] as const) {
	test(`the earlier listener's song and queue go when ${how}`, async ({ context, page, origin }) => {
		const missed = how !== 'the switch is heard';
		const plays = await playAlbumAsA(context, page, origin, missed);
		await signInFromAnotherTab(context, origin);
		if (missed) {
			await follow(page, '/search');
			await follow(page, `/album/${album}`);
			await expect(albumButton(page)).toHaveAccessibleName('Play Shared Album');
		}
		await expect.poll(() => sounding(page)).toBe(0);
		await expect(page.getByTestId('library-now-playing')).toHaveCount(0);
		await expect(page.getByRole('button', { name: 'Pause', exact: true })).toHaveCount(0);
		expect(await systemControls(page)).toEqual({ song: null, actions: [] });
		for (const action of ['pause', 'play'] as const) await system(page, action);
		await page.waitForTimeout(500);
		expect(await sounding(page)).toBe(0);
		expect(await loaded(page)).toBe(0);
		expect(plays).toEqual(['A Album Song 1']);
		await playDaylistAsB(page, plays);
	});
}

for (const webAudio of ['on', 'off'] as const) {
	const prepare = async (page: Page) => {
		if (webAudio === 'off') await page.addInitScript(() => { for (const name of ['AudioContext', 'webkitAudioContext']) Reflect.deleteProperty(globalThis, name); });
	};
	const pauseThenNext = async (page: Page) => {
		await system(page, 'pause');
		await expect.poll(() => sounding(page)).toBe(0);
		await system(page, 'nexttrack');
		await expect.poll(async () => (await systemControls(page)).song).toBe('Album Song 2');
	};

	test(`a song left by Pause and Next goes when the switch is heard, with Web Audio ${webAudio}`, async ({ context, page, origin }) => {
		await prepare(page);
		const plays = await playAlbumAsA(context, page, origin, false);
		await pauseThenNext(page);
		await signInFromAnotherTab(context, origin);
		await expect.poll(() => systemControls(page)).toEqual({ song: null, actions: [] });
		await expect.poll(() => loaded(page)).toBe(0);
		await system(page, 'play');
		await page.waitForTimeout(500);
		expect(await sounding(page)).toBe(0);
		expect(plays).toEqual(['A Album Song 1']);
		await playDaylistAsB(page, plays);
	});

	test(`Pause, Next, Play and Previous keep one listener's system controls, with Web Audio ${webAudio}`, async ({ context, page, origin }) => {
		await prepare(page);
		const plays = await playAlbumAsA(context, page, origin, false);
		await pauseThenNext(page);
		// Without a loaded song the browser takes the controls away, and Play could not reach the page.
		expect(await loaded(page)).toBe(1);

		await system(page, 'play');
		await expect.poll(() => plays).toEqual(['A Album Song 1', 'A Album Song 2']);
		await expect.poll(() => sounding(page)).toBe(1);
		await expect.poll(() => loaded(page)).toBe(1);

		await system(page, 'pause');
		await expect.poll(() => sounding(page)).toBe(0);
		await system(page, 'previoustrack');
		await expect.poll(async () => (await systemControls(page)).song).toBe('Album Song 1');
		expect(await loaded(page)).toBe(1);
		await system(page, 'play');
		await expect.poll(() => plays).toEqual(['A Album Song 1', 'A Album Song 2', 'A Album Song 1']);
		await expect.poll(() => sounding(page)).toBe(1);
		await expect.poll(() => loaded(page)).toBe(1);
	});
}
