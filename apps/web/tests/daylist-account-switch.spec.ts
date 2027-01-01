import { expect, type BrowserContext, type Page, type Request } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

type Who = 'A' | 'B';
type Kind = 'Song' | 'Radio' | 'Album' | 'Playlist';
const songs = (who: Who, kind: Kind = 'Song') => [1, 2, 3].map((n) => {
	const mbid = `${who.toLowerCase().repeat(8)}-000${['Song', 'Radio', 'Album', 'Playlist'].indexOf(kind)}-4000-8000-00000000000${n}`;
	return { mbid, track_id: mbid, title: `${who} ${kind} ${n}`, artist: `${who} Band`, artist_mbid: null, release_mbid: null, release: null, year: 2025, duration_ms: 14_000, art_url: null, available: true };
});
const daylist = (who: Who) => ({ slot: '2026-01-01-morning', part: 'morning', title: 'Thursday morning', subtitle: `For ${who}`, tracks: songs(who), reason: null });
const album = 'cccccccc-0000-4000-8000-000000000001';
const playlist = { id: 'private', name: 'A picks', description: '', is_public: false, folder_id: null, cover_url: null, track_count: 3, updated_at: 1_700_000_000 };
const binding = (who: Who) => `${who.repeat(42)}A`;

/** One browser, one cookie: every reply is for whoever is signed in when the request leaves. */
async function serve(context: BrowserContext, origin: string, autoplay?: Record<Who, boolean>) {
	const plays: { who: Who; song: string }[] = [];
	const holds: { path: string; who: Who; left: number; gate: Promise<void> }[] = [];
	const [{ body: audio }] = privateStagingAudio();
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.route((url) => url.origin === origin && url.pathname.startsWith('/v1/'), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url());
		if (pathname === '/v1/auth/magic/finish') {
			const { token } = request.postDataJSON();
			return route.fulfill({ headers: { 'set-cookie': `sid=${token}; Path=/; HttpOnly; SameSite=Lax` }, json: { ok: true, email: `${token}@example.test` } });
		}
		const who = /(?:^|; )sid=([AB])/.exec(await request.headerValue('cookie') ?? '')?.[1] as Who | undefined;
		if (!who) return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'x', retryable: false } });
		for (const hold of holds) if (hold.path === pathname && hold.who === who && hold.left-- > 0) await hold.gate;
		if (pathname.startsWith('/v1/plays/media/')) return serveFlac(route, audio);
		if (pathname === '/v1/me/daylist') return route.fulfill({ json: daylist(who) });
		if (pathname === '/v1/me/likes/session') return route.fulfill({ json: { session_binding: binding(who), items: [] } });
		if (pathname === '/v1/radio') return route.fulfill({ json: { items: songs(who, 'Radio') } });
		if (pathname === `/v1/release-groups/${album}`) return route.fulfill({ json: { album: { mbid: album, title: 'Shared Album', type: 'Album', year: 2025, artist: 'Band', artist_mbid: null, release_mbid: null, art_url: null }, tracks: songs(who, 'Album'), versions: [] } });
		if (pathname === '/v1/me/playlists') return route.fulfill({ json: { folders: [], playlists: who === 'A' ? [playlist] : [] } });
		if (pathname === '/v1/me/playlists/private' && who === 'A') return route.fulfill({ json: { ...playlist, track_mbids: songs('A', 'Playlist').map(({ mbid }) => mbid) } });
		const picked = who === 'A' && songs('A', 'Playlist').find(({ mbid }) => pathname === `/v1/tracks/${mbid}`);
		if (picked) return route.fulfill({ json: picked });
		if (autoplay && pathname === '/v1/me/settings') return route.fulfill({ json: { show_unavailable: true, autoplay: autoplay[who] } });
		if (pathname === '/v1/me/hidden') return route.fulfill({ json: { tracks: [], artists: [] } });
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId } = request.postDataJSON();
			plays.push({ who, song: trackId });
			return route.fulfill({ json: { sessionBinding: binding(who), playbackSessionId, trackId, playId: 'synthetic_play', durationMs: 14_000 } });
		}
		return route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } });
	});
	/** The next `left` replies to `who` on `path` wait until the returned function runs. */
	const hold = (path: string, who: Who, left = 1) => {
		const { promise, resolve } = Promise.withResolvers<void>();
		holds.push({ path, who, left, gate: promise });
		return resolve;
	};
	return { plays, hold };
}

async function signIn(page: Page, origin: string, who: Who) {
	await page.goto(`${origin}/auth/magic?token=${who}`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library');
}

const list = (page: Page) => page.getByRole('list', { name: 'Thursday morning songs' }).getByRole('listitem');
const play = (page: Page) => page.getByRole('main').getByRole('button', { name: 'Play Thursday morning', exact: true }).click();

/** Notes whose list was on the page at each press on Play, as the page itself saw it. */
const watchPresses = (page: Page) => page.evaluate(() => {
	const pressedOn: string[] = Reflect.set(window, 'pressedOn', []) && Reflect.get(window, 'pressedOn');
	document.addEventListener('click', ({ target }) => {
		if (!(target as Element).closest('main [aria-label^="Play "]')) return;
		pressedOn.push(/([AB]) Song 1/.exec(document.querySelector('main')!.textContent!)?.[1] ?? 'none');
	}, true);
});
const pressedOn = (page: Page) => page.evaluate(() => Reflect.get(window, 'pressedOn') as string[]);
/** The page drops the open list as soon as it hears of a sign-in. So this one listens before the page does, and presses in that same moment. */
const pressWhenHeard = (page: Page) => page.addInitScript(() => addEventListener('storage', ({ key }) => {
	if (key === 'nntune.auth.generation.v1' && Reflect.get(window, 'pressedOn')?.length === 0) document.querySelector<HTMLElement>('main [aria-label^="Play "]')!.click();
}, true));

test.use({ viewport: { width: 1440, height: 900 } });

for (const heard of [true, false]) {
	for (const how of ['in-app Back', 'Play on the open list', 'reload'] as const) {
		test(`the listener who signed in from another tab plays their own Daylist after ${how} (${heard ? 'switch heard' : 'switch missed'})`, async ({ context, page, origin }) => {
			const { plays } = await serve(context, origin);
			const onOpenList = how === 'Play on the open list';
			if (!heard) await page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
			else if (onOpenList) await pressWhenHeard(page);
			await signIn(page, origin, 'A');
			await page.goto(`${origin}/daylist`);
			await expect(list(page).first()).toContainText('A Song 1');
			if (onOpenList) await watchPresses(page);

			const other = await context.newPage();
			await signIn(other, origin, 'B');
			await other.close();

			if (how === 'reload') await page.reload();
			else if (how === 'in-app Back') {
				await page.locator('a[href="/search"]').first().click();
				await page.waitForURL('**/search');
				await page.goBack();
			} else if (!heard) await play(page);
			await expect(list(page).first()).toContainText('B Song 1');
			expect(plays).toEqual([]);
			if (onOpenList) expect(await pressedOn(page)).toEqual(['A']);

			await play(page);
			if (onOpenList) expect(await pressedOn(page)).toEqual(['A', 'B']);
			await expect(page.getByTestId('library-now-playing').first()).toContainText('B Song 1');
			await expect.poll(() => plays).toEqual([{ who: 'B', song: songs('B')[0]!.mbid }]);
			await expect(page.locator('body')).not.toContainText('A Song');
		});
	}
}

/** Storage takes nothing and gives nothing up, so a sign-in in this tab leaves only its sign in the caches. */
const refuseStorage = () => {
	for (const name of ['setItem', 'removeItem'] as const) {
		const real = Storage.prototype[name] as (...args: string[]) => void;
		Storage.prototype[name] = function (this: Storage, ...args: string[]) {
			if (this === window.localStorage) throw new DOMException('refused', 'QuotaExceededError');
			real.apply(this, args);
		};
	}
};
const signs = (page: Page) => page.evaluate(async () => (await caches.keys()).filter((key) => key.startsWith('nntune.auth.pending.')).length);

/** Until the page is told that it works again. `both` takes nothing and gives nothing up, `set` only takes nothing. */
const refuseForNow = (what: 'both' | 'set') => {
	for (const name of ['setItem', 'removeItem'] as const) {
		if (what === 'set' && name === 'removeItem') continue;
		const real = Storage.prototype[name] as (...args: string[]) => void;
		Storage.prototype[name] = function (this: Storage, ...args: string[]) {
			if (this === window.localStorage && !Reflect.get(window, 'storageWorks')) throw new DOMException('refused', 'QuotaExceededError');
			real.apply(this, args);
		};
	}
};

for (const what of ['both', 'set'] as const) {
	test(`the open error page brings the Daylist by itself, asking once, when storage works again (${what === 'both' ? 'nothing written or removed' : 'nothing written'})`, async ({ context, page, origin }) => {
		test.slow();
		const { plays } = await serve(context, origin);
		const other = await context.newPage();
		await other.addInitScript(refuseForNow, what);
		await signIn(other, origin, 'B');
		await other.close();
		await page.addInitScript(refuseForNow, what);
		const asked: string[] = [];
		page.on('request', (request) => { if (/\/v1\//.test(request.url())) asked.push(`${request.method()} ${new URL(request.url()).pathname}`); });
		await page.goto(`${origin}/daylist`);
		await expect(page.getByRole('heading', { name: 'Couldn’t load your Daylist' })).toBeVisible();
		await page.waitForLoadState('networkidle');
		asked.length = 0;
		// Longer than two looks at the storage.
		await page.waitForTimeout(7000);
		expect(asked).toEqual([]);

		await page.evaluate(() => Reflect.set(window, 'storageWorks', true));
		await expect(list(page).first()).toContainText('B Song 1');
		// Longer than one more look.
		await page.waitForTimeout(4000);
		expect(asked.filter((request) => request.endsWith('/v1/me/daylist'))).toEqual(['GET /v1/me/daylist']);
		expect(asked.filter((request) => !request.startsWith('GET '))).toEqual([]);
		expect(plays).toEqual([]);
		await play(page);
		await expect.poll(() => plays).toEqual([{ who: 'B', song: songs('B')[0]!.mbid }]);
	});
}

for (const before of ['nobody', 'A'] as const) {
	test(`the Daylist comes back after a sign-in that storage refused, with ${before} signed in before`, async ({ context, page, origin }) => {
		const { plays } = await serve(context, origin);
		if (before === 'A') {
			await signIn(page, origin, 'A');
			await page.goto(`${origin}/daylist`);
			await play(page);
			await expect.poll(() => plays).toEqual([{ who: 'A', song: songs('A')[0]!.mbid }]);
		}
		const other = await context.newPage();
		await other.addInitScript(refuseStorage);
		await signIn(other, origin, 'B');
		expect(await signs(other)).toBe(1);
		await other.close();

		const next = await context.newPage();
		await next.goto(`${origin}/daylist`);
		await expect(list(next).first()).toContainText('B Song 1');
		expect(await signs(next)).toBe(0);
		await play(next);
		await expect(next.getByTestId('library-now-playing').first()).toContainText('B Song 1');
		if (before === 'A') {
			await expect(list(page).first()).toContainText('B Song 1');
			await expect(page.locator('body')).not.toContainText('A Song');
		}
		expect(plays.slice(before === 'A' ? 1 : 0)).toEqual([{ who: 'B', song: songs('B')[0]!.mbid }]);
	});
}

async function follow(page: Page, path: string) {
	await page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		document.body.append(link);
		link.click();
		link.remove();
	}, path);
	await page.waitForURL(`**${path}`);
}

/** Scripts asked for before `settle` wait for `release`. */
async function holdScripts(page: Page) {
	const { promise, resolve } = Promise.withResolvers<void>();
	let holding = true, held = 0;
	await page.route('**/_app/immutable/**', async (route) => {
		if (holding) { held++; await promise; }
		await route.fallback();
	});
	return { release: resolve, settle: () => { holding = false; }, held: () => held };
}

const menu = async (page: Page, item: string) => {
	await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).first().click();
	await page.getByRole('menuitem', { name: item, exact: true }).click();
};
const queued = async (page: Page) => {
	const toggle = page.locator('#nt-player-queue');
	// A poll that gives up leaves its last look waiting. Without a limit that look presses the button too, later, and closes the panel again.
	const soon = { timeout: 1_000 };
	if (await toggle.getAttribute('aria-pressed', soon) !== 'true') await toggle.click(soon);
	// The panel names the current song more than once.
	return [...new Set((await page.locator('.queue-panel').innerText(soon)).match(/[AB] (Song|Radio|Album|Playlist) \d/g) ?? [])];
};
const own = songs('B').map(({ title }) => title);

for (const heard of [true, false]) for (const [item, path, ready] of [
	['Go to album radio', `/album/${album}`, 'A Album 1'],
	['Smart Shuffle', '/playlist/private', 'A Playlist 1'],
	['Start playlist radio', '/playlist/private', 'A Playlist 1']
] as const) for (const [wait, act] of [['code', 'Play'], ['code', 'Add'], ['radio and a slow session', 'Add']] as const) {
	if (heard && wait !== 'code') continue;
	test(`an earlier listener's ${item} waiting on ${wait} leaves the queue alone after ${act} (${heard ? 'switch heard' : 'switch missed'})`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin);
		if (!heard) await page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
		await signIn(page, origin, 'A');
		await page.goto(`${origin}/daylist`);
		await play(page);
		await expect.poll(() => plays.length).toBe(1);
		await follow(page, path);
		await expect(page.getByRole('main')).toContainText(ready);

		const scripts = wait === 'code' ? await holdScripts(page) : undefined;
		const radio = scripts ? undefined : hold('/v1/radio', 'A');
		const asked = scripts ? undefined : page.waitForRequest('**/v1/radio?*');
		await menu(page, item);
		if (scripts) await expect.poll(scripts.held).toBeGreaterThan(0);
		await asked;
		scripts?.settle();

		const other = await context.newPage();
		await signIn(other, origin, 'B');
		await other.close();
		const session = scripts ? undefined : hold('/v1/me/likes/session', 'B');
		await page.goBack();
		await expect(list(page).first()).toContainText('B Song 1');
		await (act === 'Play' ? play(page) : menu(page, 'Add to queue'));
		// Smart Shuffle has already asked for the session, so its read is the held one. Radio stops earlier, so this press waits instead.
		await expect.poll(() => queued(page).catch(() => [])).toEqual(own).catch((error) => { if (!session) throw error; });
		session?.();
		radio?.();
		scripts?.release();
		await expect.poll(() => queued(page).catch(() => [])).toEqual(own);
		await page.waitForTimeout(1_000);
		expect(await queued(page)).toEqual(own);
		await expect(page.getByTestId('library-now-playing').first()).toContainText('B Song 1');
		expect(plays.slice(1)).toEqual(act === 'Play' ? [{ who: 'B', song: songs('B')[0]!.mbid }] : []);
	});
}

for (const autoplay of [true, false]) for (const change of ['none', 'heard', 'missed', 'heard, old settings late', 'missed, old settings late'] as const) {
	test(`the queue ${autoplay ? 'continues' : 'stops'} after the last Daylist song when its listener has autoplay ${autoplay ? 'on' : 'off'} (switch: ${change})`, async ({ context, page, origin }) => {
		const who: Who = change === 'none' ? 'A' : 'B';
		const { plays, hold } = await serve(context, origin, { A: who === 'A' ? autoplay : !autoplay, B: autoplay });
		if (change.startsWith('missed')) await page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
		await signIn(page, origin, 'A');
		const oldSettings = change.endsWith('late') ? hold('/v1/me/settings', 'A') : undefined;
		const asked = page.waitForRequest('**/v1/me/settings');
		await page.goto(`${origin}/daylist`);
		await asked;
		await expect(list(page).first()).toContainText('A Song 1');

		if (who === 'B') {
			const other = await context.newPage();
			await signIn(other, origin, 'B');
			await other.close();
			// A page that heard of the sign-in shows B's list by itself. A press here would play it, and the next one would pause it.
			if (change.startsWith('missed')) await play(page);
			await expect(list(page).first()).toContainText('B Song 1');
		}
		await play(page);
		const playing = page.getByTestId('library-now-playing').first();
		await expect(playing).toContainText(`${who} Song 1`);
		oldSettings?.();
		for (const n of [2, 3]) {
			await page.getByRole('button', { name: 'Next track', exact: true }).click();
			await expect(playing).toContainText(`${who} Song ${n}`);
		}

		// The panel lists the current song and what follows it.
		const last = songs(who)[2]!, radio = songs(who, 'Radio');
		if (!autoplay) {
			await expect.poll(() => plays.at(-1)).toEqual({ who, song: last.mbid });
			await page.waitForTimeout(1_000);
			expect(await queued(page)).toEqual([last.title]);
			return;
		}
		await expect.poll(() => queued(page).catch(() => [])).toEqual([last, ...radio].map(({ title }) => title));
		await page.getByRole('button', { name: 'Next track', exact: true }).click();
		await expect(playing).toContainText(`${who} Radio 1`);
		await expect.poll(() => plays.at(-1)).toEqual({ who, song: radio[0]!.mbid });
	});
}

for (const heard of [true, false]) {
	test(`the earlier listener's settings cannot turn autoplay on when they arrive on the last Daylist song (${heard ? 'switch heard' : 'switch missed'})`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, { A: true, B: false });
		if (!heard) await page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
		await signIn(page, origin, 'A');
		const release = hold('/v1/me/settings', 'A', Infinity);
		const asked = page.waitForRequest('**/v1/me/settings');
		await page.goto(`${origin}/daylist`);
		const oldRead = await asked;
		await expect(list(page).first()).toContainText('A Song 1');

		const path = (request: Request) => new URL(request.url()).pathname;
		const reads: Request[] = [], radio: Request[] = [];
		page.on('requestfinished', (request) => { if (request !== oldRead && path(request) === '/v1/me/settings') reads.push(request); });
		page.on('request', (request) => { if (path(request) === '/v1/radio') radio.push(request); });
		const other = await context.newPage();
		await signIn(other, origin, 'B');
		await other.close();
		await follow(page, '/queue');
		await page.goBack();
		await expect(list(page).first()).toContainText('B Song 1');
		await play(page);
		const playing = page.getByTestId('library-now-playing').first();
		await expect(playing).toContainText('B Song 1');
		for (const n of [2, 3]) {
			await page.getByRole('button', { name: 'Next track', exact: true }).click();
			await expect(playing).toContainText(`B Song ${n}`);
		}
		const last = songs('B')[2]!;
		await expect.poll(() => plays.at(-1)).toEqual({ who: 'B', song: last.mbid });
		expect(reads).toHaveLength(1);
		expect(await (await reads[0]!.response())!.json()).toMatchObject({ autoplay: false });

		release();
		await oldRead.response();
		await page.waitForTimeout(1_000);
		expect(reads).toHaveLength(1);
		expect(radio).toEqual([]);
		expect(await queued(page)).toEqual([last.title]);
		await expect(playing).toContainText(last.title);
	});
}
