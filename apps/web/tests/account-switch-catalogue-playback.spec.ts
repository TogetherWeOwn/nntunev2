import { expect, type BrowserContext, type Page, type Route } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

type Who = 'A' | 'B';
const KINDS = ['Track', 'Popular', 'Pick', 'Chart', 'Trending', 'Search', 'Radio', 'Library', 'Album', 'Lyrics'] as const;
type Kind = (typeof KINDS)[number];
const id = (who: Who, kind: number, n: number) => `${who.toLowerCase().repeat(8)}-000${kind}-4000-8000-00000000000${n}`;
const songs = (who: Who, kind: Kind) => (kind === 'Track' || kind === 'Pick' ? [1] : [1, 2]).map((n) => {
	const mbid = id(who, KINDS.indexOf(kind), n);
	return { mbid, track_id: mbid, title: `${who} ${kind} Song ${n}`, artist: `${who} Band`, artist_mbid: null, release_mbid: null, release: null, year: 2025, duration_ms: 14_000, art_url: null, available: true };
});
const track = (who: Who) => songs(who, 'Track')[0]!.mbid;
const artist = (who: Who) => id(who, 9, 1);
const album = 'cccccccc-0000-4000-8000-000000000001';
const albumCard = { mbid: album, title: 'Synthetic album', type: 'Album', year: 2025, artist: 'Band', artist_mbid: null, release_mbid: null, art_url: null };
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
		[`/v1/release-groups/${album}`]: (who) => ({ album: albumCard, tracks: songs(who, 'Album'), versions: [] }),
		'/v1/me/playlists': () => ({ folders: [], playlists: [playlist] }),
		'/v1/me/playlists/synthetic': () => ({ ...playlist, track_mbids: songs('A', 'Album').map(({ mbid }) => mbid) }),
		...Object.fromEntries(songs('A', 'Album').map((song) => [`/v1/tracks/${song.mbid}`, () => song])),
		'/v1/me/history': () => ({ items: songs('A', 'Album').map(({ mbid }, index) => ({ play_id: `play${index}`, track_id: mbid, played_at: 1_700_000_000 - index })) }),
		'/v1/library': () => songs('A', 'Album').map(({ mbid, title }) => ({ id: mbid, title, duration_ms: 14_000 })),
		'/v1/search/lyrics': (who) => ({ items: songs(who, 'Lyrics').map((song) => ({ ...song, snippet: 'synthetic words' })) }),
		'/v1/radio': (who) => ({ items: songs(who, 'Radio') }),
		'/v1/me/likes/session': (who) => ({ session_binding: binding(who), items: [] }),
		'/v1/me/hidden': (who) => ({ artists: [], tracks: who === 'A' || !bHidesFirstSongs ? [] : (['A', 'B'] as const).flatMap((owner) =>
			KINDS.map((kind) => songs(owner, kind)[0]!)).map(({ mbid, title, artist }) => ({ id: mbid, title, artist })) }),
		'/api/library': (who) => library === 'empty' ? [] : songs(who, 'Library').map(({ mbid, title }) => ({ id: mbid, title, duration_ms: 14_000 })),
		...Object.fromEntries((['A', 'B'] as const).flatMap((owner) => [
			[`/v1/tracks/${track(owner)}`, () => songs(owner, 'Track')[0]],
			[`/v1/artists/${artist(owner)}`, () => ({ artist: { mbid: artist(owner), name: `${owner} Band` }, albums: [albumCard], top_tracks: songs(owner, 'Popular') })],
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
			const { track_id: trackId, session_id: playbackSessionId, check } = request.postDataJSON();
			// The player asks before the first answer about other devices. The question starts nothing.
			if (check) return route.fulfill({ json: { turnstile: null, playing: false } });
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
const audible = (page: Page) => page.evaluate(() => [...document.querySelectorAll('audio')].some((audio) => !audio.paused));
const nowPlaying = (page: Page) => page.getByTestId('library-now-playing').first();
const missSwitches = (page: Page) => page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));

/** `path` names one listener's songs on track and artist pages. The discography's album, charts and Search answer whoever asks. */
const surfaces = {
	track: { kind: 'Track', path: (who) => `/track/${track(who)}`, press: (page, who) => play(page, `${who} Track Song 1`), read: (who) => `/v1/tracks/${track(who)}` },
	artist: { kind: 'Popular', path: (who) => `/artist/${artist(who)}`, press: (page, who) => play(page, `${who} Band`), read: (who) => `/v1/artists/${artist(who)}` },
	discography: { kind: 'Album', path: (who) => `/artist/${artist(who)}/discography`, press: (page) => play(page, 'Synthetic album'), read: () => `/v1/release-groups/${album}` },
	'top songs': { kind: 'Chart', path: () => '/browse/charts/songs', press: (page) => play(page, 'Top songs'), read: () => '/v1/charts/tracks/week' },
	search: { kind: 'Search', path: () => '/search?q=synthetic', press: doubleClick, read: () => '/v1/search' },
	'artist pick': { kind: 'Pick', path: (who) => `/artist/${artist(who)}`, press: (page, who) => play(page, `${who} Pick Song 1`), read: (who) => `/v1/artists/${artist(who)}/pick` },
	'charts overview': { kind: 'Chart', path: () => '/browse/charts', press: doubleClick, read: () => '/v1/charts/tracks/week' },
	trending: { kind: 'Trending', path: () => '/browse/new-and-trending', press: (page) => play(page, 'New and trending'), read: () => '/v1/charts/trending' }
} satisfies Record<string, { kind: Kind; path: (who: Who) => string; press: (page: Page, who: Who) => Promise<void>; read: (who: Who) => string }>;
type Surface = keyof typeof surfaces;
const names = Object.keys(surfaces) as Surface[];
const mainPages = names.slice(0, 5);

async function expectPlaying(page: Page, list: { title: string }[]) {
	await expect(nowPlaying(page)).toContainText(list[0]!.title);
	const toggle = page.locator('#nt-player-queue');
	if (await toggle.getAttribute('aria-pressed') !== 'true') await toggle.click();
	const queued = page.getByTestId('queue-item');
	await expect(queued).toHaveCount(list.length);
	await expect(queued).toContainText(list.map(({ title }) => title));
	await expect.poll(() => audible(page)).toBe(true);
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

/** Lyrics search needs three words. */
const searchTabs = {
	All: { path: '/search?q=synthetic', kind: 'Search' },
	Songs: { path: '/search?q=synthetic&type=songs', kind: 'Search' },
	Lyrics: { path: '/search?q=three+synthetic+words&type=lyrics', kind: 'Lyrics' }
} as const satisfies Record<string, { path: string; kind: Kind }>;
const tabNames = Object.keys(searchTabs) as (keyof typeof searchTabs)[];

/** A opens Search, leaves for another page, and B signs in elsewhere. The tab still holds A's library. */
async function leaveSearchThenSwitch(context: BrowserContext, page: Page, origin: string, path: string, beforeLeaving?: () => Promise<unknown>) {
	await signIn(page, origin, 'A');
	await page.goto(origin + path);
	await expect.poll(() => page.evaluate(() => Object.values(sessionStorage).join())).toContain(binding('A'));
	await expect(rows(page).first()).toBeVisible();
	await beforeLeaving?.();
	await follow(page, surfaces.trending.path());
	await switchToB(context, origin);
}

async function answerLibrary(page: Page, release: () => void) {
	const answered = page.waitForResponse('**/api/library');
	release();
	await answered;
	await page.waitForTimeout(500);
}

for (const heard of [true, false]) for (const prior of ['played a song', 'played nothing'] as const) for (const name of tabNames) {
	test(`a song started from search ${name} keeps playing when the library answers late (earlier listener ${prior}, switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { path, kind } = searchTabs[name], own = songs('B', kind);
		const { plays, hold } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await leaveSearchThenSwitch(context, page, origin, path, prior === 'played a song' ? async () => {
			await doubleClick(page);
			await expect.poll(() => plays).toHaveLength(1);
		} : undefined);
		const earlier = plays.length;

		const release = hold('/api/library', 'B');
		await follow(page, path);
		await doubleClick(page);
		await expectPlaying(page, own);
		await answerLibrary(page, release);
		await expectPlaying(page, own);
		await expect(rows(page).first()).toContainText(own[0]!.title);
		expect(plays.slice(earlier)).toEqual([`B plays ${own[0]!.mbid}`]);
	});
}

test('a song started on another page keeps playing when search reads the library after a missed switch', async ({ context, page, origin }) => {
	const own = songs('B', 'Trending');
	const { plays, hold } = await serve(context, origin);
	await missSwitches(page);
	await leaveSearchThenSwitch(context, page, origin, searchTabs.All.path);
	const release = hold('/api/library', 'B');
	await follow(page, surfaces.track.path('B'));
	await follow(page, surfaces.trending.path());
	await surfaces.trending.press(page);
	await expectPlaying(page, own);
	await follow(page, searchTabs.All.path);
	await answerLibrary(page, release);
	await expectPlaying(page, own);
	expect(plays).toEqual([`B plays ${own[0]!.mbid}`]);
});

test('songs the earlier listener queued without a session are gone after a missed switch, and the new listener’s song keeps playing', async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin);
	const queued = page.getByRole('link', { name: 'A Track Song 1 — A Band Now Playing' });
	await missSwitches(page);
	await leaveSearchThenSwitch(context, page, origin, searchTabs.All.path, async () => {
		const refuse = (route: Route) => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'x', retryable: false } });
		await page.route('**/v1/me/likes/session', refuse);
		await follow(page, surfaces.track.path('A'));
		await rows(page).first().click({ button: 'right' });
		await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
		await expect(queued).toBeVisible();
		await page.unroute('**/v1/me/likes/session', refuse);
	});
	const release = hold('/api/library', 'B');
	await follow(page, searchTabs.All.path);
	await doubleClick(page);
	await expect(nowPlaying(page)).toContainText('B Search Song 1');
	await answerLibrary(page, release);
	await expectPlaying(page, songs('B', 'Search'));
	await expect(page.getByText('A Track Song 1')).toHaveCount(0);

	// The queue panel lists the current song and what comes next, so go back to find a song left before it.
	// Previous restarts a song that has played for three seconds. The second press then goes back.
	const previous = page.getByRole('button', { name: 'Previous track', exact: true });
	await previous.click();
	await previous.click();
	await page.waitForTimeout(500);
	await expectPlaying(page, songs('B', 'Search'));
	expect(plays).toEqual([`B plays ${songs('B', 'Search')[0]!.mbid}`]);
});

for (const name of tabNames) {
	test(`a sign-out the library reports late clears the song and results from search ${name}`, async ({ context, page, origin }) => {
		const { path, kind } = searchTabs[name];
		await serve(context, origin);
		await missSwitches(page);
		await leaveSearchThenSwitch(context, page, origin, path);
		const { promise, resolve } = Promise.withResolvers<void>();
		await page.route('**/api/library', async (route) => {
			await promise;
			await route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'x', retryable: false } });
		});
		await follow(page, path);
		await doubleClick(page);
		await expectPlaying(page, songs('B', kind));
		await context.clearCookies();
		await answerLibrary(page, resolve);
		await expect(nowPlaying(page)).toHaveCount(0);
		await expect(rows(page)).toHaveCount(0);
		await expect(main(page)).toContainText('Sign in to search the catalogue.');
		expect(await audible(page)).toBe(false);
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

test('Play starts nothing and says so when the hidden list never answers, and a picked song still plays', async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin, 'empty', true);
	await openTrendingAsA(page, origin);
	hold('/v1/me/hidden', 'B');
	await switchToB(context, origin);
	await follow(page, surfaces['top songs'].path());
	await surfaces['top songs'].press(page);
	await expect(page.getByTestId('toast')).toContainText('so nothing started');
	expect(plays).toEqual([]);
	await pickHidden(page);
	await expect.poll(() => plays).toEqual([`B plays ${songs('B', 'Chart')[0]!.mbid}`]);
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

/** Opens one of A's pages, misses the switch to B, and holds the reply that B's press waits for. The page's timers stand still
 * until the test resumes them, and no song starts before that: the player first asks about other devices. */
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
	const refreshStalePage = async (press: () => Promise<void>) => {
		const reads = { album: `/v1/release-groups/${album}`, playlist: '/v1/me/playlists/synthetic', 'Recently played': '/v1/me/history' } as const;
		const loaded = answered(page, reads[name], 'B');
		await press();
		await loaded;
		await expect(main(page)).toHaveAttribute('aria-busy', 'false');
		await expect(rows(page).first()).toContainText(listed(name, 'B')[0]!.title);
		await page.waitForTimeout(500);
		expect(await waitingPlays()).toBe(0);
		await expectNothingStarted(page);
		expect(plays).toEqual([]);
	};
	const pressPlay = async () => {
		await refreshStalePage(clickPlay);
		expect(await waitingPlays()).toBe(0);
		await clickPlay();
		await expect.poll(waitingPlays).toBe(1);
	};
	const pickAndWait = async () => {
		await refreshStalePage(pickSecond);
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
		test(`Play on ${name}, pressed after one missed switch, ${ends === 'the list arrives' ? 'plays for the listener who pressed when the list arrives' : 'starts nothing when the wait runs out, and plays once the list is there'}`, async ({ context, page, origin }) => {
			const { plays, release, pressPlay, waitingPlays } = await openAcrossMissedSwitch(context, page, origin, name, '/v1/me/hidden');
			await pressPlay();
			await expectNothingStarted(page);
			if (ends === 'the wait runs out') {
				await page.clock.runFor(2_000);
				await expect(page.getByTestId('toast').filter({ hasText: 'We couldn’t check your hidden songs, so nothing started.' })).toBeVisible();
				await expectNothingStarted(page);
				expect(plays).toEqual([]);
				const arrived = listRead(page, 'B');
				release();
				await arrived;
				// Some of these pages let go of A's songs once the press finds B, so B opens the page again.
				const [path, label] = leftOpen[name];
				await page.clock.resume();
				await follow(page, surfaces.trending.path());
				await expect(rows(page).first()).toContainText('B Trending Song 1');
				await follow(page, path);
				await main(page).getByRole('button', { name: label, exact: true }).click();
			} else {
				release();
				await expect.poll(waitingPlays).toBe(0);
				await page.clock.resume();
			}
			const song = listed(name, 'B')[1]!;
			await expect.poll(() => plays).toEqual([`B plays ${song.mbid}`]);
			await expect(nowPlaying(page)).toContainText(song.title);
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
				await page.clock.resume();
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
	await page.clock.resume();
	await expect(nowPlaying(page)).toContainText('B Album Song 2');
	await expect.poll(() => plays).toEqual([`B plays ${listed('album', 'B')[1]!.mbid}`]);
});

test('a picked song still waiting for its session at a second missed switch starts nothing, and a fresh press plays', async ({ context, page, origin }) => {
	const { plays, release, pickAndWait, playAfresh } = await openAcrossMissedSwitch(context, page, origin, 'album', SESSION);
	await pickAndWait();
	await signInElsewhere(context, origin, 'A');
	const late = answered(page, SESSION, 'B');
	release();
	await late;
	await page.clock.resume();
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

/** Two songs whose artists can be hidden too. */
const twoSongs = (who: Who, kind: Kind) => songs(who, kind).map((song, index) => ({ ...song, artist_mbid: id(who, 9, index + 2), artist: `${who} Artist ${index + 1}` }));
type Saves = { sent: string[]; answer: (response: { status: number; json: object }) => void };
/** The saves that a listener's presses lead to, each with whose cookie it had. The first one waits until it is answered here. */
async function watchSaves(context: BrowserContext, origin: string, { hides = false, waits = 1 } = {}): Promise<Saves> {
	const sent: string[] = [], first = Promise.withResolvers<{ status: number; json: object }>();
	const settings = { show_unavailable: true, tailored_recommendations: true, streaming_quality: 'auto', mono_audio: false, country: null, birthday: null, gender: null, email_news: false, email_new_music: false, autoplay: true };
	const all = (['Search', 'Album'] as const).flatMap((kind) => twoSongs('A', kind));
	await context.route((url) => url.origin === origin && (/^\/v1\/me\/(hidden|taste-exclusions|settings)/.test(url.pathname) || url.pathname === '/v1/search' || url.pathname === `/v1/release-groups/${album}`), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url()), method = request.method();
		const who = /sid=([AB])/.exec(await request.headerValue('cookie') ?? '')?.[1] as Who | undefined;
		if (!who) return route.fallback();
		if (method === 'GET') {
			if (pathname === '/v1/search') return route.fulfill({ json: { query: 'synthetic', artists: [], albums: [], tracks: twoSongs(who, 'Search') } });
			if (pathname.startsWith('/v1/release-groups/')) return route.fulfill({ json: { album: { mbid: album, title: 'Synthetic album', type: 'Album', year: 2025, artist: 'Band', artist_mbid: null, release_mbid: null, art_url: null }, tracks: twoSongs(who, 'Album'), versions: [] } });
			if (pathname === '/v1/me/settings') return route.fulfill({ json: settings });
			if (pathname === '/v1/me/taste-exclusions') return route.fulfill({ json: { items: hides && who === 'A' ? all.map(({ mbid }) => ({ kind: 'track', target_id: mbid, created_at: 1 })) : [] } });
			return route.fulfill({ json: { tracks: hides && who === 'A' ? all.map(({ mbid, title, artist }) => ({ id: mbid, title, artist })) : [], artists: hides && who === 'A' ? all.map(({ artist_mbid, artist }) => ({ id: artist_mbid, name: artist })) : [] } });
		}
		sent.push(`${who} ${method} ${pathname === '/v1/me/settings' ? JSON.stringify(request.postDataJSON()) : pathname === '/v1/me/taste-exclusions' ? request.postDataJSON().target_id : pathname.split('/').at(-1)}`);
		const response = sent.length <= waits ? await first.promise : { status: 200, json: pathname === '/v1/me/settings' ? settings : { ok: true } };
		return route.fulfill(response);
	});
	return { sent, answer: first.resolve };
}
const DONE = { status: 200, json: { ok: true } };
const pressMenu = async (page: Page, row: number, item: string) => {
	await rows(page).nth(row).click({ button: 'right' });
	await menuItem(page, item).click();
};

const NOT_ARTIST = 'Don’t play this artist', TASTE = 'Exclude from your taste profile';
const queued = {
	'hide on search': { on: 'search', item: HIDE, method: 'PUT', target: 'mbid' },
	'hide on album': { on: 'album', item: HIDE, method: 'PUT', target: 'mbid' },
	'block an artist': { on: 'search', item: NOT_ARTIST, method: 'PUT', target: 'artist_mbid' },
	'leave out of the taste profile': { on: 'search', item: TASTE, method: 'PUT', target: 'mbid' },
	'show again': { on: 'search', item: 'Show this song', method: 'DELETE', target: 'mbid' },
	'play the artist again': { on: 'album', item: 'Play this artist again', method: 'DELETE', target: 'artist_mbid' },
	'take back into the taste profile': { on: 'search', item: 'Include in your taste profile', method: 'DELETE', target: 'mbid' }
} as const;

for (const how of ['missed', 'refused by storage'] as const) for (const [name, { on, item, method, target }] of Object.entries(queued)) {
	test(`${name}: a second press that still waits for the first is not sent once someone else has signed in (switch ${how})`, async ({ context, page, origin }) => {
		await serve(context, origin);
		const { sent, answer } = await watchSaves(context, origin, { hides: method === 'DELETE' });
		const [path, kind] = openPages[on], [first, second] = twoSongs('A', kind);
		if (how === 'missed') await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(origin + path);
		await expect(rows(page).first()).toContainText(`A ${kind} Song 1`);
		await pressMenu(page, 0, item);
		await expect.poll(() => sent).toEqual([`A ${method} ${first![target]}`]);
		await pressMenu(page, 1, item);
		await page.waitForTimeout(500);
		await switchUnheard(context, page, origin, how);
		answer(DONE);
		await page.waitForTimeout(1_000);
		expect(sent).toEqual([`A ${method} ${first![target]}`]);
		await expect(page.getByText(/taste profile\.|We couldn’t/)).toHaveCount(0);
		expect(second![target]).not.toBe(first![target]);

		if (method === 'DELETE') return;
		// Their own press works at once.
		if (await rows(page).first().filter({ hasText: `B ${kind} Song 1` }).count() === 0) await page.goto(origin + path);
		await expect(rows(page).first()).toContainText(`B ${kind} Song 1`);
		await pressMenu(page, 0, item);
		await expect.poll(() => sent.slice(1)).toEqual([`B ${method} ${twoSongs('B', kind)[0]![target]}`]);
	});
}

test('three quick presses by one listener are all sent, in order, and one that fails takes back only itself', async ({ context, page, origin }) => {
	await serve(context, origin);
	const { sent, answer } = await watchSaves(context, origin);
	const [first, second] = twoSongs('A', 'Search');
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await pressMenu(page, 0, HIDE);
	await pressMenu(page, 1, HIDE);
	await pressMenu(page, 1, NOT_ARTIST);
	await expect.poll(() => sent).toEqual([`A PUT ${first!.mbid}`]);
	answer({ status: 500, json: { code: 'internal', message: 'x', retryable: false } });
	await expect.poll(() => sent).toEqual([`A PUT ${first!.mbid}`, `A PUT ${second!.mbid}`, `A PUT ${second!.artist_mbid}`]);
	await expect(page.getByText('We couldn’t do that. Try again.')).toBeVisible();
	await rows(page).nth(0).click({ button: 'right' });
	await expect(menuItem(page, HIDE)).toBeVisible();
	await page.keyboard.press('Escape');
	await rows(page).nth(1).click({ button: 'right' });
	await expect(menuItem(page, 'Show this song')).toBeVisible();
	await expect(menuItem(page, 'Play this artist again')).toBeVisible();
});

test('the next listener’s own press does not wait for the save the earlier one left behind', async ({ context, page, origin }) => {
	await serve(context, origin);
	const { sent, answer } = await watchSaves(context, origin);
	const [first] = twoSongs('A', 'Search');
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await pressMenu(page, 0, HIDE);
	await expect.poll(() => sent).toHaveLength(1);
	await pressMenu(page, 1, HIDE);
	await switchToB(context, origin);
	await expect(rows(page).first()).toContainText('B Search Song 1');
	await pressMenu(page, 0, HIDE);
	await expect.poll(() => sent).toEqual([`A PUT ${first!.mbid}`, `B PUT ${twoSongs('B', 'Search')[0]!.mbid}`]);
	answer({ status: 500, json: { code: 'internal', message: 'x', retryable: false } });
	await page.waitForTimeout(500);
	expect(sent).toHaveLength(2);
	await expect(page.getByText('We couldn’t do that. Try again.')).toHaveCount(0);
	await rows(page).nth(0).click({ button: 'right' });
	await expect(menuItem(page, 'Show this song')).toBeVisible();
});

for (const how of ['missed', 'refused by storage'] as const) {
	test(`Unhide in Settings: a second press that still waits is not sent once someone else has signed in (switch ${how})`, async ({ context, page, origin }) => {
		await serve(context, origin);
		const { sent, answer } = await watchSaves(context, origin, { hides: true });
		if (how === 'missed') await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(`${origin}/settings`);
		const press = (name: string) => page.getByRole('button', { name: `Unhide ${name}`, exact: true }).click();
		await press('A Artist 1');
		await expect.poll(() => sent).toHaveLength(1);
		await press('A Search Song 2');
		await page.waitForTimeout(500);
		await switchUnheard(context, page, origin, how);
		answer(DONE);
		await page.waitForTimeout(1_000);
		expect(sent).toEqual([expect.stringMatching(/^A DELETE /)]);
		await expect(page.getByText('We couldn’t save that change. Try again.')).toHaveCount(0);
	});

	test(`account settings: a second change that still waits is not sent once someone else has signed in (switch ${how})`, async ({ context, page, origin }) => {
		await serve(context, origin);
		const { sent, answer } = await watchSaves(context, origin);
		if (how === 'missed') await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(`${origin}/account/notifications`);
		const switches = main(page).getByRole('switch');
		await expect(switches.first()).toBeEnabled();
		await switches.nth(0).click();
		await expect.poll(() => sent).toHaveLength(1);
		await switches.nth(1).click();
		await page.waitForTimeout(500);
		await switchUnheard(context, page, origin, how);
		answer(DONE);
		await page.waitForTimeout(1_000);
		expect(sent).toEqual([expect.stringMatching(/^A PUT /)]);
	});

	test(`now playing: a second press that still waits is not sent once someone else has signed in (switch ${how})`, async ({ context, page, origin }) => {
		await serve(context, origin);
		const { sent, answer } = await watchSaves(context, origin);
		const [first] = twoSongs('A', 'Search');
		if (how === 'missed') await missSwitches(page);
		await signIn(page, origin, 'A');
		await page.goto(origin + openPages.search[0]);
		await doubleClick(page);
		await expect(nowPlaying(page)).toContainText('A Search Song 1');
		await page.locator('#nt-player-now').click();
		await page.getByRole('button', { name: HIDE, exact: true }).click();
		await expect.poll(() => sent).toEqual([`A PUT ${first!.mbid}`]);
		await page.getByRole('button', { name: NOT_ARTIST, exact: true }).click();
		await page.waitForTimeout(500);
		await switchUnheard(context, page, origin, how);
		answer(DONE);
		await page.waitForTimeout(1_000);
		expect(sent).toEqual([`A PUT ${first!.mbid}`]);
	});
}

/** The page cannot list the browser's caches, until cache listing is restored. */
const failCaches = () => {
	const real = CacheStorage.prototype.keys;
	CacheStorage.prototype.keys = function (this: CacheStorage) {
		if (!Reflect.get(window, 'cachesFail')) return real.call(this);
		return Promise.reject(new DOMException('no', 'UnknownError'));
	};
};
const cachesFail = (page: Page, blocked: boolean) => page.evaluate((fail) => { Reflect.set(window, 'cachesFail', fail); }, blocked);

for (const item of [HIDE, SONG_RADIO]) test(`${item} does nothing for the next listener when the browser could not list its caches, neither when the menu opened nor at the press`, async ({ context, page, origin }) => {
	const { plays } = await serve(context, origin);
	const { sent } = await watchSaves(context, origin);
	await page.addInitScript(failCaches);
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await cachesFail(page, true);
	await openMenu(page);
	await expect(menuItem(page, item)).toBeVisible();
	// Keep cache listing broken in this tab while B signs in. Otherwise a background
	// read can see B's cache marker and correctly close A's menu before the press.
	await switchUnheard(context, page, origin, 'refused by storage');
	const retry = page.getByText('We couldn’t do that. Try again.', { exact: true });
	await expect(retry).toBeHidden();
	// Hide updates the row optimistically and can roll it back with the same toast.
	const hidden = item === HIDE ? await rows(page).first().evaluateHandle((row) => {
		const state = { shown: false };
		new MutationObserver(() => {
			state.shown ||= row.querySelector('button[aria-label^="Unhide "]') !== null;
		}).observe(row, { childList: true, subtree: true });
		return state;
	}) : undefined;
	await menuItem(page, item).click();
	await expect(retry).toBeVisible();
	if (hidden) expect(await hidden.evaluate(({ shown }) => shown)).toBe(false);
	expect(sent).toEqual([]);
	expect(plays).toEqual([]);
	await expectNothingStarted(page);
});

/** Holds up one question for the account, as a slow browser does: the first after `pauseNext` is set to 1, the second if it is 2. */
const pauseLock = () => {
	const real = LockManager.prototype.request as (...args: unknown[]) => Promise<unknown>;
	Object.assign(LockManager.prototype, { async request(this: LockManager, ...args: unknown[]) {
		const options = args[1] as LockOptions;
		const left = Number(Reflect.get(window, 'pauseNext') ?? 0);
		if (left && options.ifAvailable && options.mode === 'shared') Reflect.set(window, 'pauseNext', left - 1);
		if (left === 1 && options.ifAvailable && options.mode === 'shared') {
			await new Promise<void>((resolve) => { Reflect.set(window, 'resume', resolve); });
		}
		return real.apply(this, args);
	} });
};

for (const how of ['missed', 'refused by storage'] as const) for (const item of [HIDE, NOT_ARTIST, TASTE]) test(`${item} is not sent for someone who signs in between the press and the request (switch ${how})`, async ({ context, page, origin }) => {
	await serve(context, origin);
	const { sent } = await watchSaves(context, origin, { waits: 0 });
	await page.addInitScript(pauseLock);
	if (how === 'missed') await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await openMenu(page);
	await expect(menuItem(page, item)).toBeVisible();
	await page.waitForTimeout(500);
	await page.evaluate(() => { Reflect.set(window, 'pauseNext', 1); });
	await menuItem(page, item).click();
	await page.waitForFunction(() => Reflect.get(window, 'resume'));
	await switchUnheard(context, page, origin, how);
	await page.evaluate(() => { (Reflect.get(window, 'resume') as () => void)(); });
	await page.waitForTimeout(1_500);
	expect(sent).toEqual([]);
});

test('search without words comes back for the next listener after a sign-out, also when the page hears of their sign-in late', async ({ context, page, origin }) => {
	await serve(context, origin);
	// The other tab says at the end that the account changed. By then this page can already have asked for the new listener. Here that word comes a second late.
	await page.addInitScript(() => addEventListener('storage', (event) => {
		if (!event.isTrusted || event.key !== 'nntune.library.auth-transition.v1' || !Reflect.get(window, 'late')) return;
		event.stopImmediatePropagation();
		const { key, newValue } = event;
		setTimeout(() => { Reflect.set(window, 'heard', true); dispatchEvent(new StorageEvent('storage', { key, newValue })); }, 1_000);
	}, true));
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/search`);
	const home = main(page).getByRole('link', { name: 'New releases', exact: true });
	await expect(home).toBeVisible();
	await signOutElsewhere(context, origin);
	await expect(main(page)).toContainText('Sign in to search');
	await page.evaluate(() => { Reflect.set(window, 'late', true); });
	await switchToB(context, origin);
	await page.waitForFunction(() => Reflect.get(window, 'heard'));
	await page.waitForTimeout(500);
	await expect(home).toBeVisible();
	await expect(main(page)).not.toContainText('Sign in to search');
});

/** The server has named `who` and their library is stored. The start page of search shows earlier, as soon as the page asks. */
const libraryArrived = (page: Page, who: Who) => expect.poll(() => page.evaluate(() => sessionStorage.getItem('nntune.library.session-binding.v1') ?? '')).toContain(binding(who));
/** `who` is signed in and may search, but has no library. */
const refuseLibrary = (context: BrowserContext, who: Who) => context.route('**/api/library', async (route) =>
	(await route.request().headerValue('cookie'))?.includes(`sid=${who}`) ? route.fulfill({ status: 403, json: { code: 'forbidden', message: 'x', retryable: false } }) : route.fallback());

/** /search without words, left open while A signs out and B signs in elsewhere. The page has B's library already. `tell` brings one of the words that the account changed, which come late. */
async function searchBeforeLateWords(context: BrowserContext, page: Page, origin: string, library: 'open' | 'refused' = 'open') {
	const { hold } = await serve(context, origin);
	if (library === 'refused') await refuseLibrary(context, 'B');
	await page.addInitScript(failCaches);
	await page.addInitScript(() => addEventListener('storage', (event) => {
		if (event.isTrusted && event.key === 'nntune.library.auth-transition.v1' && Reflect.get(window, 'late')) event.stopImmediatePropagation();
	}, true));
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/search`);
	const home = main(page).getByRole('link', { name: 'New releases', exact: true });
	await expect(home).toBeVisible();
	await signOutElsewhere(context, origin);
	await expect(main(page)).toContainText('Sign in to search');
	await page.evaluate(() => { Reflect.set(window, 'late', true); });
	await switchToB(context, origin);
	if (library === 'open') await libraryArrived(page, 'B');
	await expect(home).toBeVisible();
	const tell = () => page.evaluate(() => { dispatchEvent(new StorageEvent('storage', { key: 'nntune.library.auth-transition.v1', newValue: 'late' })); });
	return { hold, home, tell };
}

for (const when of ['while the page asks for them', 'after the page has their library'] as const) test(`search without words comes back for the next listener when another late word comes ${when}`, async ({ context, page, origin }) => {
	const { hold, home, tell } = await searchBeforeLateWords(context, page, origin);
	const release = hold('/api/library', 'B');
	const asked = page.waitForRequest('**/api/library');
	await tell();
	await asked;
	if (when === 'after the page has their library') {
		release();
		await libraryArrived(page, 'B');
	}
	await tell();
	release();
	await libraryArrived(page, 'B');
	await expect(home).toBeVisible();
	await expect(main(page)).not.toContainText('Sign in to search');
});

test('search without words comes back for the next listener when the browser could not say who is signed in after a late word', async ({ context, page, origin }) => {
	const { home, tell } = await searchBeforeLateWords(context, page, origin);
	await cachesFail(page, true);
	await tell();
	await page.waitForTimeout(500);
	await expect(main(page)).toContainText('Sign in to search');
	await cachesFail(page, false);
	await expect(home).toBeVisible();
	await expect(main(page)).not.toContainText('Sign in to search');
});

test('search without words does not ask a signed-in listener without a library to sign in, however many late words come', async ({ context, page, origin }) => {
	const { home, tell } = await searchBeforeLateWords(context, page, origin, 'refused');
	for (let words = 0; words < 3; words++) {
		const refused = page.waitForResponse('**/api/library', { timeout: 1_000 }).catch(() => {});
		await tell();
		await refused;
		await expect(home).toBeVisible();
		await expect(main(page)).not.toContainText('Sign in to search');
	}
	await signOutElsewhere(context, origin);
	await tell();
	await expect(main(page)).toContainText('Sign in to search');
});

test('search recovers when another tab sends an account event during the first no-library read', async ({ context, page, origin }) => {
	await serve(context, origin);
	await signIn(page, origin, 'A');
	const other = await context.newPage();
	await other.goto(`${origin}/robots.txt`);

	const firstRead = Promise.withResolvers<void>();
	const release = Promise.withResolvers<void>();
	await page.route('**/api/library', async (route) => {
		firstRead.resolve();
		await release.promise;
		await route.fulfill({ status: 403, json: { code: 'forbidden', message: 'x', retryable: false } });
	});
	const key = 'nntune.library.auth-transition.v1';
	await page.addInitScript((key) => {
		addEventListener('storage', (event) => {
			if (event.key === key) document.documentElement.dataset.accountEvent = 'received';
		});
	}, key);
	let receivedRefusal = false;
	page.on('response', (response) => {
		if (response.url() === `${origin}/api/library` && response.status() === 403) receivedRefusal = true;
	});
	await page.goto(`${origin}/search`);
	try {
		await firstRead.promise;
		await other.evaluate((key) => localStorage.setItem(key, 'late'), key);
		await expect(page.locator('html')).toHaveAttribute('data-account-event', 'received');
	} finally {
		release.resolve();
	}

	await expect.poll(() => receivedRefusal).toBe(true);
	await expect(main(page).getByRole('link', { name: 'New releases', exact: true })).toBeVisible();
	await expect(main(page)).not.toContainText('Sign in to search');
});

test('two search pages of a listener without a library do not keep each other asking', async ({ context, page, origin }) => {
	await serve(context, origin);
	await refuseLibrary(context, 'A');
	await signIn(page, origin, 'A');
	const second = await context.newPage();
	for (const tab of [page, second]) {
		const refused = tab.waitForResponse('**/api/library');
		await tab.goto(`${origin}/search`);
		await refused;
	}
	await page.waitForTimeout(1_000);
	let asked = 0;
	context.on('request', (request) => { if (new URL(request.url()).pathname === '/api/library') asked++; });
	await page.waitForTimeout(4_000);
	expect(asked).toBe(0);
	for (const tab of [page, second]) {
		await expect(main(tab).getByRole('link', { name: 'New releases', exact: true })).toBeVisible();
		await expect(main(tab)).not.toContainText('Sign in to search');
	}
});

test('two search pages that are both signed out do not keep each other asking', async ({ context, page, origin }) => {
	await serve(context, origin);
	await signIn(page, origin, 'A');
	const second = await context.newPage();
	for (const tab of [page, second]) {
		await tab.goto(`${origin}/search`);
		await expect(main(tab).getByRole('link', { name: 'New releases', exact: true })).toBeVisible();
	}
	await signOutElsewhere(context, origin);
	for (const tab of [page, second]) await expect(main(tab)).toContainText('Sign in to search');
	await page.waitForTimeout(1_000);
	let asked = 0;
	context.on('request', (request) => { if (new URL(request.url()).pathname === '/api/library') asked++; });
	await page.waitForTimeout(4_000);
	expect(asked).toBe(0);
});

// ── A press while someone else signs in, and one while the page still finds out who is signed in. ──
const TRY_AGAIN = /We couldn’t (do that|save (that change|this choice))\. Try again\./;
const NEWS = 'News about NNTune';
/** Buttons that act at once, each on a page that A left open. */
const direct = {
	'Unhide in Settings': { hides: true, open: async (page: Page, origin: string) => { await page.goto(`${origin}/settings`); return page.getByRole('button', { name: 'Unhide A Artist 1', exact: true }); } },
	'a choice in the account settings': { hides: false, open: async (page: Page, origin: string) => { await page.goto(`${origin}/account/notifications`); return main(page).getByRole('switch', { name: NEWS }); } },
	'Hide in Now playing': { hides: false, open: async (page: Page, origin: string) => {
		await page.goto(origin + openPages.search[0]);
		await doubleClick(page);
		await expect(nowPlaying(page)).toContainText('A Search Song 1');
		await page.locator('#nt-player-now').click();
		return page.getByRole('button', { name: HIDE, exact: true });
	} }
} as const;
/** `who` has the sign-in page of another tab open, and is about to press its button. */
async function readyToSignIn(context: BrowserContext, origin: string, who: Who) {
	const other = await context.newPage();
	await other.goto(`${origin}/auth/magic?token=${who}`);
	const enter = other.getByRole('button', { name: /sign in with this link/i });
	await expect(enter).toBeEnabled();
	return { go: () => enter.evaluate((button) => (button as HTMLElement).click()), asked: () => other.waitForRequest(`**${FINISH}`), done: async () => { await other.waitForURL('**/library'); await other.close(); } };
}

for (const [name, { hides, open }] of Object.entries(direct)) {
	for (const who of ['B', 'A'] as const) test(`${name}: a press while ${who === 'B' ? 'someone else signs' : 'the same listener signs'} in elsewhere is sent for nobody, says so, and leaves the page working`, async ({ context, page, origin }) => {
		const { hold } = await serve(context, origin), { sent } = await watchSaves(context, origin, { hides, waits: 0 });
		await missSwitches(page);
		await signIn(page, origin, 'A');
		const button = await open(page, origin);
		await expect(button).toBeEnabled();
		const release = hold(FINISH, who), other = await readyToSignIn(context, origin, who), asked = other.asked();
		await other.go();
		await asked;
		await page.bringToFront();
		await button.click();
		await page.waitForTimeout(500);
		expect(sent).toEqual([]);
		release();
		await other.done();
		await expect(page.getByText(TRY_AGAIN)).toBeVisible();
		await page.waitForTimeout(500);
		expect(sent).toEqual([]);
		// The next press is of whoever is signed in now.
		if (name === 'Unhide in Settings' && who === 'B') return expect(page.getByText('Nothing hidden')).toBeVisible();
		// The player lets go of the earlier listener’s song.
		if (name === 'Hide in Now playing' && !await button.isVisible()) return;
		await button.click();
		await expect.poll(() => sent).toEqual([expect.stringMatching(new RegExp(`^${who} `))]);
	});

	for (const after of [0, 20, 60]) test(`${name}: a press ${after} ms after someone else starts to sign in, with nothing slowed down, is not sent for them`, async ({ context, page, origin }) => {
		await serve(context, origin);
		const { sent } = await watchSaves(context, origin, { hides, waits: 0 });
		await missSwitches(page);
		await signIn(page, origin, 'A');
		const button = await open(page, origin);
		await expect(button).toBeEnabled();
		const other = await readyToSignIn(context, origin, 'B');
		await page.bringToFront();
		await other.go();
		await page.waitForTimeout(after);
		await button.evaluate((element) => (element as HTMLElement).click());
		await other.done();
		await page.waitForTimeout(1_000);
		expect(sent.filter((save) => save.startsWith('B'))).toEqual([]);
	});

	for (const how of ['missed', 'refused by storage'] as const) test(`${name}: the first press on what the earlier listener left says to try again, and the next one works (switch ${how})`, async ({ context, page, origin }) => {
		await serve(context, origin);
		const { sent } = await watchSaves(context, origin, { hides, waits: 0 });
		if (how === 'missed') await missSwitches(page);
		await signIn(page, origin, 'A');
		const button = await open(page, origin);
		await expect(button).toBeEnabled();
		await switchUnheard(context, page, origin, how);
		await button.click();
		await expect(page.getByText(TRY_AGAIN)).toBeVisible();
		expect(sent).toEqual([]);
		if (name === 'Unhide in Settings') return expect(page.getByText('Nothing hidden')).toBeVisible();
		if (name === 'Hide in Now playing' && !await button.isVisible()) return;
		await button.click();
		await expect.poll(() => sent).toEqual([expect.stringMatching(/^B PUT /)]);
	});
}

test('Play pressed while someone else signs in starts nothing, the page loads for them, and the next press plays for them', async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin);
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	const release = hold(FINISH, 'B'), other = await readyToSignIn(context, origin, 'B'), asked = other.asked();
	await other.go();
	await asked;
	await page.bringToFront();
	await doubleClick(page);
	await page.waitForTimeout(500);
	release();
	await other.done();
	await expect(rows(page).first()).toContainText('B Search Song 1');
	await page.waitForTimeout(500);
	expect(plays).toEqual([]);
	await expectNothingStarted(page);
	await doubleClick(page);
	await expect(nowPlaying(page)).toContainText('B Search Song 1');
	expect(plays).toEqual([`B plays ${twoSongs('B', 'Search')[0]!.mbid}`]);
});

for (const opened of ['before', 'during'] as const) for (const item of [HIDE, SONG_RADIO]) test(`${item}, pressed while someone else signs in in a menu opened ${opened} that, does nothing, ${opened === 'during' ? 'says so' : 'tells them nothing of it'}, and the page loads for them`, async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin), { sent } = await watchSaves(context, origin, { waits: 0 });
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	const release = hold(FINISH, 'B'), other = await readyToSignIn(context, origin, 'B'), asked = other.asked();
	await page.bringToFront();
	if (opened === 'before') await openMenu(page);
	await page.waitForTimeout(300);
	await other.go();
	await asked;
	if (opened === 'during') await openMenu(page);
	await menuItem(page, item).click();
	await page.waitForTimeout(500);
	release();
	await other.done();
	const said = page.getByText('We couldn’t do that. Try again.');
	if (opened === 'during') await expect(said).toBeVisible();
	await expect(rows(page).first()).toContainText('B Search Song 1');
	await page.waitForTimeout(500);
	if (opened === 'before') await expect(said).toHaveCount(0);
	expect(sent).toEqual([]);
	expect(plays).toEqual([]);
	await expectNothingStarted(page);
	await pressMenu(page, 0, HIDE);
	await expect.poll(() => sent).toEqual([`B PUT ${twoSongs('B', 'Search')[0]!.mbid}`]);
});

/** A signs in again elsewhere while storage refuses, so a mark stays behind. Storage works again. Nothing has told this page. */
async function leaveMark(context: BrowserContext, page: Page, origin: string) {
	await page.evaluate(refuseForNow);
	const other = await context.newPage();
	await other.addInitScript(refuseForNow);
	await signIn(other, origin, 'A');
	await other.close();
	await heal(page);
	expect(await page.evaluate(async () => (await caches.keys()).filter((key) => key.startsWith('nntune.auth.pending.')).length)).toBe(1);
}
const marked = { [HIDE]: [HIDE], [NOT_ARTIST]: [NOT_ARTIST], [TASTE]: [TASTE], 'New playlist': ['Add to playlist', 'New playlist'] } as const;
async function openMarked(context: BrowserContext, page: Page, origin: string, items: readonly string[]) {
	await serve(context, origin);
	// Its answer would make the page find the mark by itself, and close the menu, before the press.
	await context.route('**/v1/me/likes/session', () => {});
	const { sent } = await watchSaves(context, origin, { waits: 0 }), made: string[] = [];
	await context.route('**/v1/me/playlists', async (route) => {
		if (route.request().method() !== 'POST') return route.fallback();
		made.push(`${/sid=([AB])/.exec(await route.request().headerValue('cookie') ?? '')?.[1]} makes a playlist`);
		return route.fulfill({ status: 201, json: { ...playlist, id: 'made', name: 'My playlist #2', track_count: 1 } });
	});
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await leaveMark(context, page, origin);
	await page.bringToFront();
	await openMenu(page);
	if (items.length > 1) await menuItem(page, items[0]!).click();
	const item = menuItem(page, items.at(-1)!);
	await expect(item).toBeVisible();
	await page.waitForTimeout(500);
	// Leave the earlier reads pending, but let the press check the newly settled session.
	await context.unroute('**/v1/me/likes/session');
	return { item, all: () => [...sent, ...made] };
}
for (const [name, items] of Object.entries(marked)) {
	for (const turn of [1, 2, 3]) test(`${name}, after a sign-in that storage refused, is not sent for someone who signs in at question ${turn} of the press`, async ({ context, page, origin }) => {
		await page.addInitScript(pauseLock);
		const { item, all } = await openMarked(context, page, origin, items);
		await page.evaluate((n) => { Reflect.set(window, 'pauseNext', n); }, turn);
		await item.click();
		await page.waitForFunction(() => Reflect.get(window, 'resume'));
		await signInElsewhere(context, origin, 'B');
		await page.evaluate(() => { (Reflect.get(window, 'resume') as () => void)(); });
		await page.waitForTimeout(1_500);
		// By the third question the press can already have been sent for the listener who made it.
		expect(turn < 3 ? all() : all().filter((save) => save.startsWith('B'))).toEqual([]);
	});

	test(`${name}, after a sign-in that storage refused, works on the first press when nobody else signs in`, async ({ context, page, origin }) => {
		const { item, all } = await openMarked(context, page, origin, items);
		const [write] = await Promise.all([
			name !== 'New playlist' && page.waitForRequest((request) =>
				request.method() === 'PUT' && /^\/v1\/me\/(hidden\/|taste-exclusions$)/.test(new URL(request.url()).pathname)),
			item.click()
		]);
		if (write) expect(await write.headerValue('x-nntune-session-binding')).toBe(binding('A'));
		await expect.poll(all).toEqual([expect.stringMatching(/^A /)]);
	});
}
for (const after of [0, 100, 300, 500]) test(`a slow browser does not store ${HIDE} for someone who starts to sign in ${after} ms after the press, after a sign-in that storage refused`, async ({ context, page, origin }) => {
	const { item, all } = await openMarked(context, page, origin, [HIDE]), other = await readyToSignIn(context, origin, 'B');
	await page.bringToFront();
	await page.evaluate(() => {
		const real = CacheStorage.prototype.keys;
		CacheStorage.prototype.keys = async function (this: CacheStorage) { await new Promise((resolve) => setTimeout(resolve, 400)); return real.call(this); };
	});
	await item.click();
	await page.waitForTimeout(after);
	await other.go();
	await other.done();
	await page.waitForTimeout(1_500);
	expect(all().filter((save) => save.startsWith('B'))).toEqual([]);
});

for (const heard of [true, false]) test(`the account settings work again by themselves after a switch, and the profile shows nothing of the earlier listener (switch ${heard ? 'heard' : 'found out at a press'})`, async ({ context, page, origin }) => {
	await serve(context, origin);
	const { sent } = await watchSaves(context, origin, { waits: 0 });
	await context.route((url) => url.origin === origin && url.pathname === '/v1/me/settings', async (route) => {
		if (route.request().method() !== 'GET') return route.fallback();
		const who = /sid=([AB])/.exec(await route.request().headerValue('cookie') ?? '')?.[1];
		return route.fulfill({ json: { show_unavailable: true, tailored_recommendations: true, streaming_quality: 'auto', mono_audio: false, country: who === 'A' ? 'SE' : 'NO', birthday: null, gender: null, email_news: false, email_new_music: false, autoplay: true } });
	});
	if (!heard) await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/account/profile`);
	const country = page.getByLabel('Country or region');
	await expect(country).toHaveValue('SE');
	await country.selectOption('DK');
	await switchToB(context, origin);
	if (!heard) await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect(country).toHaveValue('NO');
	expect(sent).toEqual([]);
	await country.selectOption('FI');
	await page.getByRole('button', { name: 'Save', exact: true }).click();
	await expect.poll(() => sent).toEqual([expect.stringMatching(/^B PUT .*"country":"FI"/)]);
});

/** The saved library as the API keeps it, and an album whose artist's list waits for A until `answer` runs. A write that names another sign-in is refused. */
async function keepAlbums(context: BrowserContext, origin: string) {
	const stored: string[] = [], list = Promise.withResolvers<void>(), kept: Record<Who, object[]> = { A: [], B: [] };
	const card = { ...albumCard, artist: 'A Band', artist_mbid: artist('A') };
	await context.route((url) => url.origin === origin && (url.pathname.startsWith('/v1/me/library') || [`/v1/release-groups/${album}`, `/v1/artists/${artist('A')}`].includes(url.pathname)), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url()), method = request.method(), headers = await request.allHeaders();
		const who = /sid=([AB])/.exec(headers['cookie'] ?? '')?.[1] as Who | undefined;
		if (!who) return route.fallback();
		if (pathname.startsWith('/v1/release-groups/')) return route.fulfill({ json: { album: card, tracks: songs(who, 'Album'), versions: [] } });
		if (pathname.startsWith('/v1/artists/')) {
			if (who === 'A') await list.promise;
			return route.fulfill({ json: { artist: { mbid: artist('A'), name: 'A Band' }, albums: [card], top_tracks: [] } });
		}
		if (method !== 'GET') {
			const body = request.postDataJSON() as { session_binding?: string; items?: { id: string }[] } | null;
			const named = method === 'POST' ? body?.session_binding : headers['x-nntune-session-binding'];
			if (named !== binding(who)) return route.fulfill({ status: 412, json: { code: 'x', message: 'x', retryable: false } });
			const [kind, item] = pathname.split('/').slice(4), now = { ...body, kind, id: item, saved_at: 1_700_000_000_000, pinned_at: null };
			stored.push(...(body?.items ?? [now]).map(({ id }) => `${who} saves ${id}`));
			kept[who].push(...(body?.items ?? [now]).map((row) => ({ pinned_at: null, ...row })));
			if (method !== 'POST') return route.fulfill({ json: now });
		}
		return route.fulfill({ json: { items: kept[who], session_binding: binding(who) } });
	});
	return { stored, answer: list.resolve };
}
const heart = (page: Page) => main(page).getByRole('button', { name: 'Save to Your Library' });
async function saveWhileListWaits(context: BrowserContext, page: Page, origin: string, before = async () => {}) {
	const kept = await keepAlbums(context, origin);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/album/${album}`);
	await expect(rows(page).first()).toContainText('A Album Song 1');
	await before();
	await heart(page).click();
	await page.waitForTimeout(300);
	expect(kept.stored).toEqual([]);
	return kept;
}
for (const how of ['heard', 'missed', 'refused by storage'] as const) for (const left of [false, true]) {
	test(`an album save that still waits is not stored for someone who signs in meanwhile, whose own save is (switch ${how}${left ? ', page left' : ''})`, async ({ context, page, origin }) => {
		await serve(context, origin);
		if (how === 'missed') await missSwitches(page);
		const { stored, answer } = await saveWhileListWaits(context, page, origin);
		if (left) await follow(page, '/browse/charts/songs');
		await (how === 'heard' ? switchToB(context, origin) : switchUnheard(context, page, origin, how));
		answer();
		await page.waitForTimeout(2_500);
		expect(stored).toEqual([]);

		await follow(page, '/browse/charts');
		await follow(page, `/album/${album}`);
		await expect(rows(page).first()).toContainText('B Album Song 1');
		await expect(heart(page)).toHaveAttribute('aria-pressed', 'false');
		await heart(page).click();
		await expect.poll(() => stored).toEqual([`B saves ${album}`]);
	});
}
for (const marked of [false, true]) test(`an album save that waited is stored once for the listener who pressed${marked ? ', after a sign-in of theirs that storage refused' : ''}`, async ({ context, page, origin }) => {
	await serve(context, origin);
	const known = Promise.withResolvers<void>();
	const { stored, answer } = await saveWhileListWaits(context, page, origin, async () => {
		if (!marked) return;
		// Its answer would make the page find the mark before the save does.
		await context.route('**/v1/me/likes/session', async (route) => { await known.promise; await route.fallback(); });
		await leaveMark(context, page, origin);
	});
	answer();
	await page.waitForTimeout(500);
	known.resolve();
	await expect.poll(() => stored).toEqual([`A saves ${album}`]);
	await page.waitForTimeout(1_000);
	expect(stored).toHaveLength(1);
	await expect(heart(page)).toHaveAttribute('aria-pressed', 'true');
});

/**
 * The API with what it stores of each listener's own choices. An answer names its sign-in, and a change that names another one is refused.
 * While it is `down` no read works, and one from `before` the names neither gives nor asks for any.
 */
async function storeChoices(context: BrowserContext, origin: string, answers: { read?: (path: string) => Promise<'down' | 'unnamed' | void> } = {}) {
	const nothing = () => ({ hidden: [] as string[], taste: [] as string[], mono: false, country: null as string | null });
	const own = { A: nothing(), B: nothing() }, api = { down: false, before: false, lists: 0 };
	let refused = 0;
	await context.route((url) => url.origin === origin && /^\/v1\/me\/(hidden|taste-exclusions|settings)/.test(url.pathname), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url()), method = request.method();
		const who = /sid=([AB])/.exec(await request.headerValue('cookie') ?? '')?.[1] as Who | undefined;
		if (!who) return route.fallback();
		const how = method === 'GET' ? await answers.read?.(pathname) : undefined;
		if (how === 'down') return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'x', retryable: true } });
		const mine = own[who], name = api.before || how === 'unnamed' ? {} : { session_binding: binding(who) };
		const settings = () => ({ show_unavailable: true, mono_audio: mine.mono, country: mine.country, ...name });
		if (method === 'GET') {
			if (api.down) return route.fulfill({ status: 503, json: { error: 'unavailable' } });
			if (pathname === '/v1/me/settings') return route.fulfill({ json: settings() });
			if (pathname === '/v1/me/taste-exclusions') return route.fulfill({ json: { items: mine.taste.map((target_id) => ({ kind: 'track', target_id, created_at: 1 })), ...name } });
			api.lists++;
			return route.fulfill({ json: { tracks: mine.hidden.map((id) => ({ id, title: 'Song', artist: 'Band' })), artists: [], ...name } });
		}
		if (!api.before && await request.headerValue('x-nntune-session-binding') !== binding(who)) {
			refused++;
			return route.fulfill({ status: 412, json: { error: 'session binding mismatch' } });
		}
		const target = pathname.split('/').at(-1)!;
		if (pathname === '/v1/me/settings') {
			const { mono_audio: mono = mine.mono, country = mine.country } = request.postDataJSON();
			Object.assign(mine, { mono, country });
		}
		else if (pathname === '/v1/me/taste-exclusions') mine.taste.push(request.postDataJSON().target_id);
		else mine.hidden = [...mine.hidden.filter((id) => id !== target), ...(method === 'PUT' ? [target] : [])];
		return route.fulfill({ json: pathname === '/v1/me/settings' ? settings() : { ok: true } });
	});
	return { own, api, refused: () => refused };
}
/** Only the cookie changes. Nothing in the browser tells the open page. */
const onlyTheCookie = (context: BrowserContext, origin: string) => context.addCookies([{ name: 'sid', value: 'B', url: origin, httpOnly: true, sameSite: 'Lax' }]);

for (const [item, list] of [[HIDE, 'hidden'], [TASTE, 'taste']] as const) test(`${item}: after the cookie alone changed, the earlier listener’s page stores nothing, loads for the next one, and then works for them`, async ({ context, page, origin }) => {
	await serve(context, origin);
	await watchSaves(context, origin);
	const { own, refused } = await storeChoices(context, origin);
	await signIn(page, origin, 'A');
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await rows(page).first().click({ button: 'right' });
	await expect(menuItem(page, item)).toBeVisible();
	await onlyTheCookie(context, origin);
	await menuItem(page, item).click();
	await expect.poll(refused).toBe(1);
	await expect(page.getByText(/Try again\./)).toBeVisible();
	await expect(rows(page).first()).toContainText('B Search Song 1');
	expect([own.A[list], own.B[list]]).toEqual([[], []]);
	await pressMenu(page, 0, item);
	await expect.poll(() => own.B[list]).toEqual([twoSongs('B', 'Search')[0]!.mbid]);
	expect(own.A[list]).toEqual([]);
	expect(refused()).toBe(1);
});

test('an account setting: after the cookie alone changed, the earlier listener’s page stores nothing, loads for the next one, and then works for them', async ({ context, page, origin }) => {
	await serve(context, origin);
	const { own, refused } = await storeChoices(context, origin);
	own.B.mono = true;
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/settings`);
	const mono = page.getByRole('switch', { name: 'Mono audio' });
	await expect(mono).toBeEnabled();
	await expect(mono).toHaveAttribute('aria-checked', 'false');
	await onlyTheCookie(context, origin);
	await mono.click();
	await expect.poll(refused).toBe(1);
	await expect(mono).toBeEnabled();
	await expect(mono).toHaveAttribute('aria-checked', 'true');
	expect([own.A.mono, own.B.mono]).toEqual([false, true]);
	await mono.click();
	await expect.poll(() => own.B.mono).toBe(false);
	expect(refused()).toBe(1);
});

/** Opens Search with a song's menu on Hide, while the three choices are answered as `read` says. */
async function openHide(context: BrowserContext, page: Page, origin: string, read: (path: string) => Promise<'down' | 'unnamed' | void>, verifySession?: 'search' | 'library') {
	await serve(context, origin);
	const answers: Parameters<typeof storeChoices>[2] = {}, choices = await storeChoices(context, origin, answers);
	const libraryHidden = verifySession === 'library'
		? page.waitForResponse((response) => response.url() === origin + '/v1/me/hidden' && response.ok())
		: undefined;
	await signIn(page, origin, 'A');
	if (libraryHidden) await Promise.all([library(page, true), libraryHidden]);
	if (verifySession === 'search') await library(page, false);
	answers.read = read;
	const [named] = await Promise.all([
		verifySession === 'search' && page.waitForResponse((response) => response.url().endsWith(SESSION) && response.ok()),
		page.goto(origin + openPages.search[0])
	]);
	if (named) expect(await named.json()).toMatchObject({ session_binding: binding('A') });
	await expect(rows(page).first()).toContainText('A Search Song 1');
	return { ...choices, answers };
}

test(`${HIDE}: a page that loaded none of its choices stores nothing for the next listener after the cookie alone changed`, async ({ context, page, origin }) => {
	const { own, answers } = await openHide(context, page, origin, async () => 'down', 'search');
	await rows(page).first().click({ button: 'right' });
	await expect(menuItem(page, HIDE)).toBeVisible();
	await onlyTheCookie(context, origin);
	answers.read = undefined;
	const [write] = await Promise.all([
		page.waitForRequest((request) => request.method() === 'PUT' && request.url().includes('/v1/me/hidden/tracks/')),
		menuItem(page, HIDE).click()
	]);
	expect(await write.headerValue('x-nntune-session-binding')).toBe(binding('A'));
	await expect(page.getByText('We couldn’t do that. Try again.')).toBeVisible();
	await expect(rows(page).first()).toContainText('B Search Song 1');
	expect([own.A.hidden, own.B.hidden]).toEqual([[], []]);
});

/** Whether the browser has checked whose its library data is. Without that, as before the first check of a sign-in, a page has no name at all while no read works. */
const library = (page: Page, checked: boolean) => checked ? page.waitForFunction(() => !!localStorage.getItem('nntune.library.owner.v1')) : page.addInitScript(() => {
	const get = Storage.prototype.getItem;
	Storage.prototype.getItem = function (key) { return key === 'nntune.library.owner.v1' ? null : get.call(this, key); };
});
for (const checked of [true, false]) test(`${HIDE}: pressed after no read had worked and the cookie alone changed, stores nothing for the next listener (library ${checked ? '' : 'not '}checked)`, async ({ context, page, origin }) => {
	await serve(context, origin);
	await watchSaves(context, origin);
	const { own, api, refused } = await storeChoices(context, origin);
	await signIn(page, origin, 'A');
	await library(page, checked);
	await context.route('**/v1/me/likes/session', (route) => api.down ? route.fulfill({ status: 503, json: {} }) : route.fallback());
	api.down = true;
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await page.waitForTimeout(500);
	api.down = false;
	await onlyTheCookie(context, origin);
	await pressMenu(page, 0, HIDE);
	await expect.poll(refused).toBe(1);
	await expect(page.getByText(checked ? 'We couldn’t do that. Try again.' : 'We couldn’t do that. Reload this page and try again.')).toBeVisible();
	expect([own.A.hidden, own.B.hidden]).toEqual([[], []]);
	// Without any name before the press, the page cannot tell that somebody else is there.
	if (!checked) return;
	await expect(rows(page).first()).toContainText('B Search Song 1');
	await pressMenu(page, 0, HIDE);
	await expect.poll(() => own.B.hidden).toEqual([twoSongs('B', 'Search')[0]!.mbid]);
	expect(own.A.hidden).toEqual([]);
});

for (const how of ['is slow', 'failed once'] as const) test(`${HIDE}: stored once for the listener who pressed when the hidden list ${how}`, async ({ context, page, origin }) => {
	const { promise, resolve } = Promise.withResolvers<void>();
	let lists = 0;
	// Exercise a failed list for a listener whose session Library has verified.
	const { own, refused } = await openHide(context, page, origin, async (path) => {
		if (path !== '/v1/me/hidden' || lists++) return;
		if (how === 'failed once') return 'down';
		await promise;
	}, how === 'failed once' ? 'library' : undefined);
	await expect.poll(() => lists).toBe(1);
	await pressMenu(page, 0, HIDE);
	resolve();
	await expect.poll(() => own.A.hidden).toEqual([twoSongs('A', 'Search')[0]!.mbid]);
	await expect(page.getByText(/again\./)).toHaveCount(0);
	expect([own.A.hidden.length, own.B.hidden, refused()]).toEqual([1, [], 0]);
});

test(`${HIDE}: a page whose answers named no sign-in tells the listener to reload it, and works after that`, async ({ context, page, origin }) => {
	const { own, refused, answers } = await openHide(context, page, origin, async () => 'unnamed');
	await library(page, false);
	await context.route('**/v1/me/likes/session', (route) => route.fulfill({ status: 503, json: { code: 'unavailable', message: 'x', retryable: true } }));
	await page.reload();
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await pressMenu(page, 0, HIDE);
	await expect(page.getByText('We couldn’t do that. Reload this page and try again.')).toBeVisible();
	expect([own.A.hidden, own.B.hidden, refused()]).toEqual([[], [], 1]);
	answers.read = undefined;
	await page.reload();
	await pressMenu(page, 0, HIDE);
	await expect.poll(() => own.A.hidden).toEqual([twoSongs('A', 'Search')[0]!.mbid]);
});

test('a song that was hidden stays shown after Hide and Show pressed quickly while the hidden list had not worked, also once it has', async ({ context, page, origin }) => {
	await serve(context, origin);
	await watchSaves(context, origin);
	const { own, api, refused } = await storeChoices(context, origin), song = twoSongs('A', 'Search')[0]!.mbid;
	own.A.hidden = [song];
	await signIn(page, origin, 'A');
	await library(page, true);
	api.down = true;
	await page.goto(origin + openPages.search[0]);
	await expect(rows(page).first()).toContainText('A Search Song 1');
	await page.waitForTimeout(500);
	api.down = false;
	await pressMenu(page, 0, HIDE);
	await pressMenu(page, 0, 'Show this song');
	await expect.poll(() => own.A.hidden).toEqual([]);
	api.lists = 0;
	await follow(page, '/daylist');
	await expect.poll(() => api.lists).toBe(1);
	await follow(page, openPages.search[0]);
	await rows(page).first().click({ button: 'right' });
	await expect(menuItem(page, HIDE)).toBeVisible();
	expect(own.A.hidden).toEqual([]);
	expect(refused()).toBe(0);
});

for (const checked of [true, false]) test(`a profile that an API from before the names gave is not saved for the next listener, who then sees their own (library ${checked ? '' : 'not '}checked)`, async ({ context, page, origin }) => {
	await serve(context, origin);
	const { own, api, refused } = await storeChoices(context, origin);
	own.A.country = 'SE';
	own.B.country = 'NO';
	await signIn(page, origin, 'A');
	await library(page, checked);
	api.before = true;
	await page.goto(`${origin}/account/profile`);
	const country = page.getByLabel('Country or region'), save = page.getByRole('button', { name: 'Save', exact: true });
	await expect(country).toHaveValue('SE');
	api.before = false;
	await onlyTheCookie(context, origin);
	await save.click();
	await expect.poll(refused).toBe(1);
	await expect(country).toHaveValue('NO');
	expect([own.A.country, own.B.country]).toEqual(['SE', 'NO']);
	await country.selectOption('FI');
	await save.click();
	await expect.poll(() => own.B.country).toBe('FI');
	expect([own.A.country, refused()]).toEqual(['SE', 1]);
});

test('after the cookie alone changed, a Hide that is refused also ends what another tab plays and shows for the earlier listener', async ({ context, page, origin }) => {
	await serve(context, origin);
	await watchSaves(context, origin);
	const { own, refused } = await storeChoices(context, origin);
	await signIn(page, origin, 'A');
	const other = await context.newPage();
	for (const tab of [other, page]) {
		await tab.goto(origin + openPages.search[0]);
		await expect(rows(tab).first()).toContainText('A Search Song 1');
	}
	await doubleClick(other);
	await expectPlaying(other, twoSongs('A', 'Search'));
	await onlyTheCookie(context, origin);
	await pressMenu(page, 0, HIDE);
	await expect.poll(refused).toBe(1);
	for (const tab of [other, page]) await expect(rows(tab).first()).toContainText('B Search Song 1');
	await expect(other.getByText('A Search Song')).toHaveCount(0);
	expect(await other.evaluate(() => [...document.querySelectorAll('audio')].some((audio) => !audio.paused))).toBe(false);
	expect([own.A.hidden, own.B.hidden]).toEqual([[], []]);
});

test('Home Save during another tab’s sign-in sends nothing and the next press saves once', async ({ context, page, origin }) => {
	const { hold } = await serve(context, origin, 'populated');
	const { stored } = await keepAlbums(context, origin);
	await context.route('**/v1/releases', (route) => route.fulfill({ json: [
		{ ...albumCard, mbid: id('A', 8, 2), release_type: 'Album', release_group_mbid: album }
	] }));
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(origin + '/home');
	const save = page.getByRole('region', { name: 'Albums in your library' }).getByRole('button', { name: 'Save Synthetic album' });
	await expect(save).toHaveAttribute('aria-pressed', 'false');
	const release = hold(FINISH, 'B'), other = await readyToSignIn(context, origin, 'B'), asked = other.asked();
	await page.bringToFront();
	await other.go();
	await asked;
	try {
		await save.click();
		expect(stored).toEqual([]);
	} finally { release(); }
	await other.done();
	const retry = page.getByText('We couldn’t do that. Try again.');
	await expect.poll(async () => stored.length > 0 || await retry.isVisible()).toBe(true);
	expect(stored).toEqual([]);
	await expect(retry).toBeVisible();
	await save.click();
	await expect.poll(() => stored).toEqual([`B saves ${album}`]);
	await expect(save).toHaveAttribute('aria-pressed', 'true');
});

test('search results stay when another tab of the same listener is refused the library', async ({ context, page, origin }) => {
	await serve(context, origin);
	await refuseLibrary(context, 'A');
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/search?q=synthetic`);
	const song = main(page).getByText('A Search Song 1').first();
	await expect(song).toBeVisible();
	const heard = page.evaluate(() => new Promise<void>((resolve) => addEventListener('storage', ({ key, newValue }) => { if (key === 'nntune.library.auth-transition.v1' && newValue) resolve(); })));
	await (await context.newPage()).goto(`${origin}/search`);
	await heard;
	await page.waitForTimeout(500);
	await expect(song).toBeVisible();
	await expect(main(page)).not.toContainText('Searching for');
});

test('Save in a discography left open across a missed switch saves once for the new listener on the first press', async ({ context, page, origin }) => {
	await serve(context, origin);
	const { stored, answer } = await keepAlbums(context, origin);
	answer();
	await missSwitches(page);
	await signIn(page, origin, 'A');
	await page.goto(`${origin}/artist/${artist('A')}/discography`);
	const save = main(page).getByRole('button', { name: 'Save Synthetic album', exact: true });
	await expect(save).toHaveAttribute('aria-pressed', 'false');
	await switchToB(context, origin);
	await save.click();
	await expect.poll(() => stored).toEqual([`B saves ${album}`]);
	await expect(save).toHaveAttribute('aria-pressed', 'true');
	expect(stored).toEqual([`B saves ${album}`]);
});
