import { expect, type BrowserContext, type Page } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

type Who = 'A' | 'B';
const KINDS = ['Track', 'Popular', 'Pick', 'Chart', 'Trending', 'Search', 'Radio', 'Library', 'Album'] as const;
type Kind = (typeof KINDS)[number];
const id = (who: Who, kind: number, n: number) => `${who.toLowerCase().repeat(8)}-000${kind}-4000-8000-00000000000${n}`;
const songs = (who: Who, kind: Kind) => (kind === 'Track' || kind === 'Pick' ? [1] : [1, 2]).map((n) => {
	const mbid = id(who, KINDS.indexOf(kind), n);
	return { mbid, track_id: mbid, title: `${who} ${kind} Song ${n}`, artist: `${who} Band`, artist_mbid: null, release_mbid: null, release: null, year: 2025, duration_ms: 14_000, art_url: null, available: true };
});
const track = (who: Who) => songs(who, 'Track')[0]!.mbid;
const artist = (who: Who) => id(who, 9, 1);
const album = 'cccccccc-0000-4000-8000-000000000001';
const playlist = { id: 'synthetic', name: 'Synthetic playlist', description: '', is_public: false, folder_id: null, cover_url: null, track_count: 2, updated_at: 1_700_000_000 };
const binding = (who: Who) => `${who.repeat(42)}A`;

/** One browser, one cookie: every reply is for whoever is signed in when the request leaves. */
async function serve(context: BrowserContext, origin: string, library: 'empty' | 'populated' = 'empty', bHidesFirstSongs = false) {
	const plays: string[] = [];
	const holds: { path: string; who: Who; gate: Promise<void> }[] = [];
	const [{ body: audio }] = privateStagingAudio();
	const chart = (who: Who, kind: Kind) => ({ items: songs(who, kind).map((song, index) => ({ rank: index + 1, plays: 1, track: song })) });
	const replies: Record<string, (who: Who) => unknown> = {
		'/v1/charts/tracks/week': (who) => chart(who, 'Chart'),
		'/v1/charts/albums/week': () => ({ items: [] }),
		'/v1/charts/trending': (who) => chart(who, 'Trending'),
		'/v1/search': (who) => ({ query: 'synthetic', artists: [], albums: [], tracks: songs(who, 'Search') }),
		[`/v1/release-groups/${album}`]: (who) => ({ album: { mbid: album, title: 'Synthetic album', type: 'Album', year: 2025, artist: 'Band', artist_mbid: null, release_mbid: null, art_url: null }, tracks: songs(who, 'Album'), versions: [] }),
		'/v1/me/playlists': () => ({ folders: [], playlists: [playlist] }),
		'/v1/me/playlists/synthetic': () => ({ ...playlist, track_mbids: songs('A', 'Album').map(({ mbid }) => mbid) }),
		...Object.fromEntries(songs('A', 'Album').map((song) => [`/v1/tracks/${song.mbid}`, () => song])),
		'/v1/me/history': () => ({ items: songs('A', 'Album').map(({ mbid }, index) => ({ play_id: `play${index}`, track_id: mbid, played_at: 1_700_000_000 - index })) }),
		'/v1/library': () => songs('A', 'Album').map(({ mbid, title }) => ({ id: mbid, title, duration_ms: 14_000 })),
		'/v1/radio': (who) => ({ items: songs(who, 'Radio') }),
		'/v1/me/likes/session': (who) => ({ session_binding: binding(who), items: [] }),
		'/v1/me/hidden': (who) => ({ artists: [], tracks: who === 'A' || !bHidesFirstSongs ? [] : (['A', 'B'] as const).flatMap((owner) =>
			KINDS.map((kind) => songs(owner, kind)[0]!)).map(({ mbid, title, artist }) => ({ id: mbid, title, artist })) }),
		'/api/library': (who) => library === 'empty' ? [] : songs(who, 'Library').map(({ mbid, title }) => ({ id: mbid, title, duration_ms: 14_000 })),
		...Object.fromEntries((['A', 'B'] as const).flatMap((owner) => [
			[`/v1/tracks/${track(owner)}`, () => songs(owner, 'Track')[0]],
			[`/v1/artists/${artist(owner)}`, () => ({ artist: { mbid: artist(owner), name: `${owner} Band` }, albums: [], top_tracks: songs(owner, 'Popular') })],
			[`/v1/artists/${artist(owner)}/pick`, () => ({ pick: songs(owner, 'Pick')[0] })]
		]))
	};
	const waitForHolds = async (path: string, who: Who) => { for (const hold of holds) if (hold.path === path && hold.who === who) await hold.gate; };
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.route((url) => url.origin === origin && (url.pathname.startsWith('/v1/') || url.pathname === '/api/library'), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url());
		if (pathname === '/v1/auth/magic/finish') {
			const { token } = request.postDataJSON();
			await waitForHolds(pathname, token);
			return route.fulfill({ headers: { 'set-cookie': `sid=${token}; Path=/; HttpOnly; SameSite=Lax` }, json: { ok: true, email: `${token}@example.test` } });
		}
		if (pathname === '/v1/session/logout') return route.fulfill({ headers: { 'set-cookie': 'sid=; Path=/; Max-Age=0' }, json: { ok: true } });
		const who = /(?:^|; )sid=([AB])/.exec(await request.headerValue('cookie') ?? '')?.[1] as Who | undefined;
		if (!who) return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'x', retryable: false } });
		await waitForHolds(pathname, who);
		if (pathname.startsWith('/v1/plays/media/')) return serveFlac(route, audio);
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId } = request.postDataJSON();
			plays.push(`${who} plays ${trackId}`);
			return route.fulfill({ json: { sessionBinding: binding(who), playbackSessionId, trackId, playId: 'synthetic_play', durationMs: 14_000 } });
		}
		const reply = replies[pathname];
		if (!reply) return route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } });
		return route.fulfill({ headers: { 'x-nntune-session-binding': binding(who) }, json: reply(who) });
	});
	/** Replies to `who` on `path` wait until the returned function runs. */
	const hold = (path: string, who: Who) => {
		const { promise, resolve } = Promise.withResolvers<void>();
		holds.push({ path, who, gate: promise });
		return resolve;
	};
	return { plays, hold };
}

async function signIn(page: Page, origin: string, who: Who) {
	await page.goto(`${origin}/auth/magic?token=${who}`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library');
}

async function switchToB(context: BrowserContext, origin: string) {
	const other = await context.newPage();
	await signIn(other, origin, 'B');
	await other.close();
}

/** Opens `path` as a link in the app does, without a reload. */
async function follow(page: Page, path: string) {
	await page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		document.body.append(link);
		link.click();
		link.remove();
	}, path);
	await page.waitForURL(`**${path}`);
}

const main = (page: Page) => page.getByRole('main');
const play = (page: Page, name: string) => main(page).getByRole('button', { name: `Play ${name}`, exact: true }).click();
const rows = (page: Page) => main(page).getByRole('list').getByRole('listitem').filter({ hasText: /Song \d/ });
const doubleClick = (page: Page) => rows(page).first().dblclick();
const nowPlaying = (page: Page) => page.getByTestId('library-now-playing').first();
const missSwitches = (page: Page) => page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));

/** `path` names one listener's songs on track and artist pages. Charts and Search answer whoever asks. */
const surfaces = {
	track: { kind: 'Track', path: (who) => `/track/${track(who)}`, press: (page, who) => play(page, `${who} Track Song 1`), read: (who) => `/v1/tracks/${track(who)}` },
	artist: { kind: 'Popular', path: (who) => `/artist/${artist(who)}`, press: (page, who) => play(page, `${who} Band`), read: (who) => `/v1/artists/${artist(who)}` },
	'top songs': { kind: 'Chart', path: () => '/browse/charts/songs', press: (page) => play(page, 'Top songs'), read: () => '/v1/charts/tracks/week' },
	search: { kind: 'Search', path: () => '/search?q=synthetic', press: doubleClick, read: () => '/v1/search' },
	'artist pick': { kind: 'Pick', path: (who) => `/artist/${artist(who)}`, press: (page, who) => play(page, `${who} Pick Song 1`), read: (who) => `/v1/artists/${artist(who)}/pick` },
	'charts overview': { kind: 'Chart', path: () => '/browse/charts', press: doubleClick, read: () => '/v1/charts/tracks/week' },
	trending: { kind: 'Trending', path: () => '/browse/new-and-trending', press: (page) => play(page, 'New and trending'), read: () => '/v1/charts/trending' }
} satisfies Record<string, { kind: Kind; path: (who: Who) => string; press: (page: Page, who: Who) => Promise<void>; read: (who: Who) => string }>;
type Surface = keyof typeof surfaces;
const names = Object.keys(surfaces) as Surface[];
const mainPages = names.slice(0, 4);

async function expectPlaying(page: Page, list: { title: string }[]) {
	await expect(nowPlaying(page)).toContainText(list[0]!.title);
	const toggle = page.locator('#nt-player-queue');
	if (await toggle.getAttribute('aria-pressed') !== 'true') await toggle.click();
	const queued = page.getByTestId('queue-item');
	await expect(queued).toHaveCount(list.length);
	await expect(queued).toContainText(list.map(({ title }) => title));
	await expect.poll(() => page.evaluate(() => [...document.querySelectorAll('audio')].some((audio) => !audio.paused))).toBe(true);
}

test.use({ viewport: { width: 1440, height: 900 } });

for (const heard of [true, false]) for (const name of names) for (const library of ['empty', 'populated'] as const) {
	if (library === 'populated' && !mainPages.includes(name)) continue;
	test(`the listener who signed in from another tab plays from ${name} on the first press (switch ${heard ? 'heard' : 'missed'}, ${library} library)`, async ({ context, page, origin }) => {
		const { kind, path, press } = surfaces[name], before = surfaces[name === 'trending' ? 'track' : 'trending'];
		const { plays } = await serve(context, origin, library);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(origin + before.path('A'));
		await before.press(page, 'A');
		await expect.poll(() => plays).toHaveLength(1);

		await switchToB(context, origin);
		await follow(page, path('B'));
		await press(page, 'B');
		await expectPlaying(page, songs('B', kind));
		expect(plays.slice(1)).toEqual([`B plays ${songs('B', kind)[0]!.mbid}`]);
	});
}

for (const heard of [true, false]) for (const name of mainPages) {
	test(`${name} left open across a ${heard ? 'heard switch loads for the new listener and plays on the first press' : 'missed switch loads for the new listener on the first press and plays on the next'}`, async ({ context, page, origin }) => {
		const { kind, path, press, read } = surfaces[name];
		const { plays } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(origin + path('A'));
		await expect(main(page)).toContainText(`A ${kind} Song 1`);
		const loaded = page.waitForResponse(async (response) => new URL(response.url()).pathname === read('A') && ((await response.request().headerValue('cookie')) ?? '').includes('sid=B'));
		await switchToB(context, origin);

		if (!heard) await press(page, 'A');
		await loaded;
		const shown = name === 'track' || name === 'artist' ? 'A' : 'B';
		await expect(main(page)).toContainText(`${shown} ${kind} Song 1`);
		await expect(nowPlaying(page)).toHaveCount(0);
		expect(plays).toEqual([]);

		await press(page, shown);
		await expectPlaying(page, songs(shown, kind));
		expect(plays).toEqual([`B plays ${songs(shown, kind)[0]!.mbid}`]);
	});
}

for (const heard of [true, false]) {
	test(`a song started from search keeps playing when the library answers late in a tab that held the earlier listener’s library (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { search, trending } = surfaces, own = songs('B', 'Search');
		const { plays, hold } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(origin + search.path());
		await expect.poll(() => page.evaluate(() => Object.values(sessionStorage).join())).toContain(binding('A'));
		await search.press(page);
		await expect.poll(() => plays).toHaveLength(1);
		await follow(page, trending.path());
		await switchToB(context, origin);

		const release = hold('/api/library', 'B');
		await follow(page, search.path());
		await search.press(page);
		await expectPlaying(page, own);
		const answered = page.waitForResponse('**/api/library');
		release();
		await answered;
		await page.waitForTimeout(500);
		await expectPlaying(page, own);
		await expect(rows(page).first()).toContainText(own[0]!.title);
		expect(plays.slice(1)).toEqual([`B plays ${own[0]!.mbid}`]);
	});
}

for (const name of mainPages) for (const wait of ['Play', 'song radio'] as const) {
	test(`the earlier listener’s ${wait} from ${name}, still waiting at the switch, leaves the new listener’s queue alone`, async ({ context, page, origin }) => {
		const { kind, path, press } = surfaces[name], own = songs('B', kind);
		const { plays, hold } = await serve(context, origin);
		await signIn(page, origin, 'A');
		await page.goto(origin + path('A'));
		const startRadio = async () => {
			await rows(page).first().click({ button: 'right' });
			await page.getByRole('menuitem', { name: 'Go to song radio', exact: true }).click();
		};
		const slow = wait === 'Play' ? '/v1/me/likes/session' : '/v1/radio';
		const release = hold(slow, 'A');
		const asked = page.waitForRequest((request) => new URL(request.url()).pathname === slow);
		await (wait === 'Play' ? press(page, 'A') : startRadio());
		await asked;

		await switchToB(context, origin);
		await follow(page, surfaces.trending.path('B'));
		await follow(page, path('B'));
		await press(page, 'B');
		await expectPlaying(page, own);
		release();
		await page.waitForTimeout(500);
		await expectPlaying(page, own);
		expect(plays).toEqual([`B plays ${own[0]!.mbid}`]);

		await startRadio();
		await expect(nowPlaying(page)).toContainText('B Radio Song 1');
	});
}

const FINISH = '/v1/auth/magic/finish';
const radio = async (page: Page) => {
	await main(page).getByRole('button', { name: 'More options', exact: true }).first().click();
	await page.getByRole('menuitem', { name: 'Go to artist radio', exact: true }).click();
};
const pickHidden = (page: Page) => rows(page).filter({ hasText: 'Song 1' }).dblclick();
const answered = (page: Page, path: string, who: Who) => page.waitForResponse(async (response) =>
	new URL(response.url()).pathname === path && ((await response.request().headerValue('cookie')) ?? '').includes(`sid=${who}`));
const listRead = (page: Page, who: Who) => answered(page, '/v1/me/hidden', who);

/** Signs `who` in from another tab. When the switch is heard, the reply waits until this tab has reacted to it. */
async function switchWhilePageReacts(context: BrowserContext, page: Page, origin: string, who: Who, hold: (path: string, who: Who) => () => void, heard = true) {
	const release = hold(FINISH, who), other = await context.newPage();
	await other.goto(`${origin}/auth/magic?token=${who}`);
	await other.getByRole('button', { name: /sign in with this link/i }).click();
	if (heard) await expect(main(page)).toHaveAttribute('aria-busy', 'true');
	return async () => {
		release();
		await other.waitForURL('**/library');
		await other.close();
	};
}

async function openTrendingAsA(page: Page, origin: string) {
	await signIn(page, origin, 'A');
	await page.goto(origin + surfaces.trending.path());
	await expect(rows(page).first()).toContainText('A Trending Song 1');
}

for (const heard of [true, false]) for (const [action, name, press, song] of [
	['Play', 'artist', surfaces.artist.press, songs('B', 'Popular')[1]!],
	['radio', 'artist', radio, songs('B', 'Radio')[1]!],
	['Play', 'top songs', surfaces['top songs'].press, songs('B', 'Chart')[1]!],
	['the hidden song', 'search', pickHidden, songs('B', 'Search')[0]!],
	['the hidden song', 'track', surfaces.track.press, songs('B', 'Track')[0]!]
] as const) {
	test(`${action} on ${name} ${action === 'the hidden song' ? 'plays when the new listener picks it' : 'skips the new listener’s hidden first song'} (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin, 'empty', true);
		if (!heard) await missSwitches(page);
		await openTrendingAsA(page, origin);
		const read = listRead(page, 'B');
		await (await switchWhilePageReacts(context, page, origin, 'B', hold, heard))();
		await follow(page, surfaces[name].path('B'));
		await read;
		await press(page, 'B');
		await expect(nowPlaying(page)).toContainText(song.title);
		expect(plays).toEqual([`B plays ${song.mbid}`]);
	});
}

test('Play pressed before the new listener’s hidden list arrives waits for it, and a picked song does not', async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin, 'empty', true);
	await openTrendingAsA(page, origin);
	const release = hold('/v1/me/hidden', 'B'), [hiddenSong, open] = songs('B', 'Chart');
	await switchToB(context, origin);
	await follow(page, surfaces['top songs'].path());
	await surfaces['top songs'].press(page);
	await pickHidden(page);
	await expect(nowPlaying(page)).toContainText(hiddenSong!.title);
	await surfaces['top songs'].press(page);
	release();
	await expect(nowPlaying(page)).toContainText(open!.title);
	expect(plays).toEqual([hiddenSong, open].map((song) => `B plays ${song!.mbid}`));
});

test('Play still starts when the hidden list never answers', async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin, 'empty', true);
	await openTrendingAsA(page, origin);
	hold('/v1/me/hidden', 'B');
	await switchToB(context, origin);
	await follow(page, surfaces['top songs'].path());
	await surfaces['top songs'].press(page);
	await expect.poll(() => plays).toHaveLength(1);
});

test('a hidden list that arrives after a second switch is not used for the next listener', async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin, 'empty', true);
	await openTrendingAsA(page, origin);
	const release = hold('/v1/me/hidden', 'B');
	const asked = page.waitForRequest('**/v1/me/hidden');
	await switchToB(context, origin);
	await asked;
	const read = listRead(page, 'A');
	await (await switchWhilePageReacts(context, page, origin, 'A', hold))();
	await read;
	release();
	await follow(page, surfaces['top songs'].path());
	await surfaces['top songs'].press(page);
	await expect(nowPlaying(page)).toContainText('A Chart Song 1');
	expect(plays).toEqual([`A plays ${songs('A', 'Chart')[0]!.mbid}`]);
});

test('a second sign-in queued behind the first still loads the last listener’s hidden list', async ({ context, page, origin }) => {
	const { hold } = await serve(context, origin, 'empty', true);
	await openTrendingAsA(page, origin);
	const finishFirst = await switchWhilePageReacts(context, page, origin, 'A', hold);
	const last = await context.newPage(), read = listRead(page, 'B');
	await last.goto(`${origin}/auth/magic?token=B`);
	await last.getByRole('button', { name: /sign in with this link/i }).click();
	await expect.poll(() => page.evaluate(async () => (await navigator.locks.query()).pending?.some(({ mode }) => mode === 'exclusive'))).toBe(true);
	await finishFirst();
	await read;
});

const leftOpen = { album: [`/album/${album}`, 'Play Synthetic album'], playlist: ['/playlist/synthetic', 'Play Synthetic playlist'], 'Recently played': ['/library/recent', 'Play'] } as const;

type LeftOpen = keyof typeof leftOpen;
/** The album answers whoever asks. The other two pages list the same songs for both listeners. */
const listed = (name: LeftOpen, who: Who) => songs(name === 'album' ? who : 'A', 'Album');
const SESSION = '/v1/me/likes/session';

/** Counts the presses of Play that are waiting for the hidden list: that wait alone sets a two-second timer, and clears it when the list arrives. */
async function watchWaitingPlays(page: Page) {
	await page.evaluate(() => {
		const waiting = new Set<number>(), set = window.setTimeout.bind(window), clear = window.clearTimeout.bind(window);
		Object.assign(window, {
			waiting,
			setTimeout: (run: (...args: unknown[]) => void, ms?: number, ...args: unknown[]) => {
				const timer = set(() => { waiting.delete(timer); run(...args); }, ms);
				if (ms === 2_000) waiting.add(timer);
				return timer;
			},
			clearTimeout: (timer?: number) => { waiting.delete(timer!); clear(timer); }
		});
	});
	return () => page.evaluate(() => (window as unknown as { waiting: Set<number> }).waiting.size);
}

/** The player bar, with its queue button, is there only once a song can play. */
async function expectNothingStarted(page: Page) {
	await expect(nowPlaying(page)).toHaveCount(0);
	await expect(page.locator('#nt-player-queue')).toHaveCount(0);
}

/** Opens one of A's pages, misses the switch to B, and holds the reply that B's press waits for. The page's timers stand still. */
async function openAcrossMissedSwitch(context: BrowserContext, page: Page, origin: string, name: LeftOpen, waitsFor: string) {
	const { plays, hold } = await serve(context, origin, 'empty', true);
	await missSwitches(page);
	await page.clock.install();
	await signIn(page, origin, 'A');
	const [path, label] = leftOpen[name];
	await page.goto(origin + path);
	await expect(rows(page).first()).toContainText('A Album Song 1');
	const waitingPlays = await watchWaitingPlays(page);
	let sessionReads = 0;
	page.on('request', (request) => { if (new URL(request.url()).pathname === SESSION) sessionReads++; });
	const release = hold(waitsFor, 'B');
	await switchToB(context, origin);
	await page.clock.pauseAt(await page.evaluate(() => Date.now() + 1_000));

	const clickPlay = () => main(page).getByRole('button', { name: label, exact: true }).click();
	const pickSecond = () => rows(page).nth(1).dblclick();
	/** A press on A's album plays nothing and loads the album for B, whose own press then counts. The other pages have no such step. */
	const refreshStaleAlbum = async (press: () => Promise<void>) => {
		if (name !== 'album') return;
		const loaded = answered(page, `/v1/release-groups/${album}`, 'B');
		await press();
		await loaded;
		await expect(main(page)).toHaveAttribute('aria-busy', 'false');
		await expect(rows(page).first()).toContainText('B Album Song 1');
		await page.waitForTimeout(500);
		expect(await waitingPlays()).toBe(0);
		await expectNothingStarted(page);
		expect(plays).toEqual([]);
	};
	const pressPlay = async () => {
		await refreshStaleAlbum(clickPlay);
		expect(await waitingPlays()).toBe(0);
		await clickPlay();
		await expect.poll(waitingPlays).toBe(1);
	};
	const pickAndWait = async () => {
		await refreshStaleAlbum(pickSecond);
		const before = sessionReads;
		await pickSecond();
		await expect.poll(() => sessionReads).toBe(before + 1);
	};
	/** Opens the page again for A, then makes one press on the second song, which a late start on the first would show up beside. */
	const playAfresh = async () => {
		await page.clock.resume();
		await follow(page, surfaces.trending.path());
		await expect(rows(page).first()).toContainText('A Trending Song 1');
		await follow(page, path);
		await expect(rows(page).first()).toContainText('A Album Song 1');
		await pickSecond();
		await expect(nowPlaying(page)).toContainText('A Album Song 2');
		expect(plays).toEqual([`A plays ${listed(name, 'A')[1]!.mbid}`]);
	};
	return { plays, release, pressPlay, pickAndWait, playAfresh, waitingPlays };
}

async function signInElsewhere(context: BrowserContext, origin: string, who: Who) {
	const other = await context.newPage();
	await signIn(other, origin, who);
	await other.close();
}

async function signOutElsewhere(context: BrowserContext, origin: string) {
	const other = await context.newPage();
	await other.goto(`${origin}/account/security`);
	const done = other.waitForResponse('**/v1/session/logout');
	await main(other).getByRole('button', { name: 'Sign out', exact: true }).click();
	await done;
	await other.close();
}

for (const name of Object.keys(leftOpen) as LeftOpen[]) {
	for (const ends of ['the list arrives', 'the wait runs out'] as const) {
		test(`Play on ${name}, pressed after one missed switch, plays for the listener who pressed when ${ends}`, async ({ context, page, origin }) => {
			const { plays, release, pressPlay, waitingPlays } = await openAcrossMissedSwitch(context, page, origin, name, '/v1/me/hidden');
			await pressPlay();
			await expectNothingStarted(page);
			if (ends === 'the list arrives') release();
			else await page.clock.runFor(2_000);
			const song = listed(name, 'B')[ends === 'the list arrives' ? 1 : 0]!;
			await expect.poll(() => plays).toEqual([`B plays ${song.mbid}`]);
			await expect(nowPlaying(page)).toContainText(song.title);
			expect(await waitingPlays()).toBe(0);
		});

		for (const next of ['switch', 'sign-out'] as const) {
			test(`Play on ${name}, still waiting at a second missed ${next}, starts nothing when ${ends}, and a fresh press plays`, async ({ context, page, origin }) => {
				const { plays, release, pressPlay, playAfresh, waitingPlays } = await openAcrossMissedSwitch(context, page, origin, name, '/v1/me/hidden');
				await pressPlay();
				await (next === 'switch' ? signInElsewhere(context, origin, 'A') : signOutElsewhere(context, origin));
				expect(await waitingPlays()).toBe(1);
				if (ends === 'the list arrives') release();
				else await page.clock.runFor(2_000);
				await expect.poll(waitingPlays).toBe(0);
				await page.waitForTimeout(500);
				await expectNothingStarted(page);
				expect(plays).toEqual([]);

				if (next === 'sign-out') await signInElsewhere(context, origin, 'A');
				await playAfresh();
			});
		}
	}
}

test('a picked song waiting for its session after one missed switch plays for the listener who pressed', async ({ context, page, origin }) => {
	const { plays, release, pickAndWait } = await openAcrossMissedSwitch(context, page, origin, 'album', SESSION);
	await pickAndWait();
	await expectNothingStarted(page);
	release();
	await expect(nowPlaying(page)).toContainText('B Album Song 2');
	expect(plays).toEqual([`B plays ${listed('album', 'B')[1]!.mbid}`]);
});

test('a picked song still waiting for its session at a second missed switch starts nothing, and a fresh press plays', async ({ context, page, origin }) => {
	const { plays, release, pickAndWait, playAfresh } = await openAcrossMissedSwitch(context, page, origin, 'album', SESSION);
	await pickAndWait();
	await signInElsewhere(context, origin, 'A');
	const late = answered(page, SESSION, 'B');
	release();
	await late;
	await page.waitForTimeout(500);
	await expectNothingStarted(page);
	expect(plays).toEqual([]);
	await playAfresh();
});

/** Until the page is told that it works again, storage takes nothing and gives nothing up. A sign-in then leaves only its mark in the caches. */
const refuseForNow = () => {
	for (const name of ['setItem', 'removeItem'] as const) {
		const real = Storage.prototype[name] as (...args: string[]) => void;
		Storage.prototype[name] = function (this: Storage, ...args: string[]) {
			if (this === window.localStorage && !Reflect.get(window, 'storageWorks')) throw new DOMException('refused', 'QuotaExceededError');
			real.apply(this, args);
		};
	}
};
const heal = (page: Page) => page.evaluate(() => { Reflect.set(window, 'storageWorks', true); });

/** B signs in elsewhere, and the open page does not hear of it: it missed the event, or storage refused the sign-in and works again now. */
async function switchUnheard(context: BrowserContext, page: Page, origin: string, how: 'missed' | 'refused by storage') {
	if (how === 'missed') return switchToB(context, origin);
	await page.evaluate(refuseForNow);
	const other = await context.newPage();
	await other.addInitScript(refuseForNow);
	await signIn(other, origin, 'B');
	await other.close();
	await heal(page);
}

const HIDE = 'Hide this song', SONG_RADIO = 'Go to song radio';
const menuItem = (page: Page, name: string) => page.getByRole('menuitem', { name, exact: true });
const openMenu = (page: Page) => rows(page).first().click({ button: 'right' });
async function watchHides(context: BrowserContext) {
	const hides: string[] = [];
	await context.route('**/v1/me/hidden/tracks/*', async (route) => {
		hides.push(`${/sid=([AB])/.exec(await route.request().headerValue('cookie') ?? '')?.[1]} hides ${new URL(route.request().url()).pathname.split('/').at(-1)}`);
		return route.fulfill({ json: { ok: true } });
	});
	return hides;
}
const openPages = { search: [surfaces.search.path(), 'Search'], album: [`/album/${album}`, 'Album'] } as const;

for (const how of ['missed', 'refused by storage'] as const) for (const name of ['search', 'album'] as const) {
	const [path, kind] = openPages[name];
	for (const item of [HIDE, SONG_RADIO]) test(`${item} in a menu the earlier listener opened on ${name} does nothing for the next one, whose own menu works (switch ${how})`, async ({ context, page, origin }) => {
		const { plays } = await serve(context, origin), hides = await watchHides(context);
		if (how === 'missed') await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(origin + path);
		await expect(rows(page).first()).toContainText(`A ${kind} Song 1`);
		await openMenu(page);
		await expect(menuItem(page, item)).toBeVisible();
		await switchUnheard(context, page, origin, how);

		await menuItem(page, item).click();
		await expect(rows(page).first()).toContainText(`B ${kind} Song 1`);
		await page.waitForTimeout(500);
		expect(hides).toEqual([]);
		expect(plays).toEqual([]);
		await expectNothingStarted(page);

		await openMenu(page);
		await menuItem(page, item).click();
		if (item === HIDE) await expect.poll(() => hides).toEqual([`B hides ${songs('B', kind)[0]!.mbid}`]);
		else await expect(nowPlaying(page)).toContainText('B Radio Song 1');
		expect(plays).toEqual(item === HIDE ? [] : [`B plays ${songs('B', 'Radio')[0]!.mbid}`]);
	});
}

test('the next listener’s own menu on a page the earlier one left open works on the first press', async ({ context, page, origin }) => {
	await serve(context, origin);
	const hides = await watchHides(context);
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await switchUnheard(context, page, origin, 'refused by storage');
	await openMenu(page);
	await menuItem(page, HIDE).click();
	await expect.poll(() => hides).toEqual([`B hides ${songs('A', 'Search')[0]!.mbid}`]);
	await expect(rows(page).first()).toContainText('B Search Song 1');
});

for (const how of ['missed', 'refused by storage'] as const) test(`a submenu opened after the switch still belongs to the listener who opened its menu (switch ${how})`, async ({ context, page, origin }) => {
	const { plays } = await serve(context, origin);
	const made: string[] = [];
	page.on('request', (request) => { if (request.method() === 'POST' && new URL(request.url()).pathname.startsWith('/v1/me/playlists')) made.push(request.url()); });
	if (how === 'missed') await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await openMenu(page);
	const list = menuItem(page, 'Add to playlist');
	await expect(list).toBeVisible();
	await switchUnheard(context, page, origin, how);
	await list.click();
	await menuItem(page, 'New playlist').click();
	await expect(rows(page).first()).toContainText('B Search Song 1');
	await page.waitForTimeout(500);
	expect(made).toEqual([]);
	expect(plays).toEqual([]);
});

test('search does not ask a signed-in listener to sign in while storage refuses, and searches by itself once it works', async ({ context, page, origin }) => {
	await serve(context, origin);
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await page.evaluate(() => {
		const said: string[] = Reflect.set(window, 'said', []) && Reflect.get(window, 'said');
		new MutationObserver(() => { if (document.querySelector('main')?.textContent?.includes('Sign in to search')) said.push('sign in'); }).observe(document, { childList: true, subtree: true, characterData: true });
	});
	await page.evaluate(refuseForNow);
	const other = await context.newPage();
	await other.addInitScript(refuseForNow);
	await signIn(other, origin, 'B');
	await other.close();
	await main(page).getByRole('link', { name: 'Songs', exact: true }).click();
	await expect(main(page)).toContainText('Search isn’t available right now.');
	await expect(rows(page)).toHaveCount(0);
	await heal(page);
	await expect(rows(page).first()).toContainText('B Search Song 1');
	expect(await page.evaluate(() => Reflect.get(window, 'said'))).toEqual([]);
});

test('search without words does not ask the next listener to sign in', async ({ context, page, origin }) => {
	await serve(context, origin);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/search`);
	await expect(main(page).getByRole('link', { name: 'New releases', exact: true })).toBeVisible();
	await switchToB(context, origin);
	await page.waitForTimeout(1_000);
	await expect(main(page)).not.toContainText('Sign in to search');
	await expect(main(page).getByRole('link', { name: 'New releases', exact: true })).toBeVisible();
});

test('search without words asks to sign in after a sign-out elsewhere', async ({ context, page, origin }) => {
	await serve(context, origin);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/search`);
	await expect(main(page).getByRole('link', { name: 'New releases', exact: true })).toBeVisible();
	await signOutElsewhere(context, origin);
	await expect(main(page)).toContainText('Sign in to search');
});
