import { expect, type BrowserContext, type Page } from '@playwright/test';
import { privateStagingAudio } from '../../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac } from './private-music-fixture.js';

type Who = 'A' | 'B';
const KINDS = ['Track', 'Popular', 'Pick', 'Chart', 'Trending', 'Search', 'Radio', 'Library', 'Album', 'Mix'] as const;
export type Kind = (typeof KINDS)[number];
export const id = (who: Who, kind: number, n: number) => `${who.toLowerCase().repeat(8)}-00${String(kind).padStart(2, '0')}-4000-8000-00000000000${n}`;
export const albumId = (who: Who) => id(who, 20, 1);
const releaseId = (who: Who) => id(who, 21, 1);
const artistId = (who: Who) => id(who, 22, 1);
export const songs = (who: Who, kind: Kind) => (kind === 'Track' || kind === 'Pick' ? [1] : [1, 2, 3, 4]).map((n) => {
	const mbid = id(who, KINDS.indexOf(kind), n);
	return { mbid, track_id: mbid, title: `${who} ${kind} Song ${n}`, artist: `${who} Band`, artist_mbid: null, release_mbid: null, release: null, year: 2025, duration_ms: 14_000, medium_no: 1, track_no: n, art_url: null, available: true };
});
/** B hides songs 1 and 3 of every list and A song 2. So a start on song 1 used no list or A's, and Next from song 2 must reach song 4. */
const HIDES: Record<Who, readonly number[]> = { A: [2], B: [1, 3] };
const hiddenList = (who: Who, hides = HIDES[who]) => (['A', 'B'] as const).flatMap((owner) => KINDS.flatMap((kind) => songs(owner, kind)))
	.filter(({ mbid }) => hides.includes(Number(mbid.at(-1)))).map(({ mbid, title, artist }) => ({ id: mbid, title, artist }));
export const COMMANDS = '/v1/me/devices/phone-1/commands', TABLET_COMMANDS = '/v1/me/devices/tablet-1/commands';
export const HIDDEN = '/v1/me/hidden', FINISH = '/v1/auth/magic/finish';
const binding = (who: Who) => `${who.repeat(42)}A`;
export const whoAsked = (cookie: string | null) => /(?:^|; )sid=([AB])/.exec(cookie ?? '')?.[1] as Who | undefined;

/** Another device, once a test turns it on. `track` is what it reports, or nothing when null, `sent` holds the commands it got and `moved` the song a transfer gave it. */
const scripted = (track?: string | null) => ({ on: false, paused: false, /** Has been sent commands, but has not run them yet. */ late: false, track, sent: [] as string[], moved: undefined as string | undefined,
	/** Reports `song`, playing. */
	starts(song = this.moved) { this.track = song; this.paused = false; } });

/** One browser, one cookie: every reply is for whoever is signed in when the request leaves. */
export async function serve(context: BrowserContext, origin: string, library: 'empty' | 'populated' = 'empty') {
	const plays: string[] = [], asks: Who[] = [];
	let one = false;
	/** `orders` is what the phone sends to this page. */
	const phone = Object.assign(scripted(), { orders: [] as object[] }), tablet = scripted(null);
	/** With `one`, only song 1 of every list can play. */
	const lists = (who: Who, kind: Kind) => songs(who, kind).map((song, index) => ({ ...song, available: !one || index === 0 }));
	const hides: Record<Who, readonly number[]> = { ...HIDES };
	/** What `path` does for `who`: wait, or fail with this status. Neither set means it answers. */
	const faults = new Map<string, Promise<503 | undefined> | 401 | 503>();
	/** Songs whose file waits, and is missing when this ends with 404. */
	const files = new Map<string, Promise<404 | undefined>>();
	/** Songs that wait to start, and then cannot. */
	const refused = new Map<string, Promise<void>>();
	const [{ body: audio }] = privateStagingAudio();
	const chart = (who: Who, kind: Kind) => ({ items: lists(who, kind).map((song, index) => ({ rank: index + 1, plays: 1, track: song })) });
	const album = (who: Who) => ({ mbid: albumId(who), release_mbid: releaseId(who), title: `${who} Album`, type: 'Album', year: 2025, artist: `${who} Band`, artist_mbid: null, art_url: null });
	const replies: Record<string, (who: Who) => unknown> = {
		'/v1/charts/tracks/week': (who) => chart(who, 'Chart'),
		'/v1/charts/albums/week': () => ({ items: [] }),
		'/v1/charts/trending': (who) => chart(who, 'Trending'),
		'/v1/search': (who) => ({ query: 'synthetic', artists: [], albums: [], tracks: lists(who, 'Search') }),
		'/v1/radio': (who) => ({ items: lists(who, 'Radio') }),
		'/v1/me/mixes': (who) => ({ generated_for: '2026-01-01', week: '2026-W01', reason: null, mixes: [{ id: 'daily-1', kind: 'daily', title: 'Daily Mix 1', subtitle: `For ${who}`, tracks: lists(who, 'Mix'), missing: [] }] }),
		'/v1/new-releases': (who) => ({ items: [{ ...album(who), release_date: '2026-01-01', available: true }], next_cursor: null }),
		'/v1/me/likes/session': (who) => ({ session_binding: binding(who), items: [] }),
		'/v1/me/taste/session': (who) => ({ session_binding: binding(who), items: [] }),
		'/v1/me/likes': (who) => ({ session_binding: binding(who), items: songs(who, 'Library').slice(0, one ? 1 : 4).map(({ mbid }, index) => ({ kind: 'track', target_id: mbid, created_at: 1_700_000_000 - index })) }),
		'/v1/me/hidden': (who) => ({ tracks: hiddenList(who, hides[who]), artists: [] }),
		'/api/library': (who) => library === 'empty' ? [] : songs(who, 'Library').slice(0, one ? 1 : 4).map(({ mbid, title }) => ({ id: mbid, like_target_id: mbid, title, duration_ms: 14_000 })),
		...Object.fromEntries((['A', 'B'] as const).flatMap((owner) => [
			[`/v1/tracks/${songs(owner, 'Track')[0]!.mbid}`, () => songs(owner, 'Track')[0]],
			[`/v1/release-groups/${albumId(owner)}`, () => ({ album: album(owner), tracks: lists(owner, 'Album'), versions: [] })],
			[`/v1/artists/${artistId(owner)}`, () => ({ artist: { mbid: artistId(owner), name: `${owner} Band` }, albums: [], top_tracks: lists(owner, 'Popular') })],
			[`/v1/artists/${artistId(owner)}/pick`, () => ({ pick: songs(owner, 'Pick')[0] })]
		]))
	};
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.route((url) => url.origin === origin && (url.pathname.startsWith('/v1/') || url.pathname === '/api/library'), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url());
		if (pathname === '/v1/auth/magic/finish') {
			const { token } = request.postDataJSON();
			await faults.get(`${pathname} ${token}`);
			return route.fulfill({ headers: { 'set-cookie': `sid=${token}; Path=/; HttpOnly; SameSite=Lax` }, json: { ok: true, email: `${token}@example.test` } });
		}
		if (pathname === '/v1/session/logout') return route.fulfill({ headers: { 'set-cookie': 'sid=; Path=/; Max-Age=0' }, json: { ok: true } });
		const who = whoAsked(await request.headerValue('cookie'));
		if (!who) return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'x', retryable: false } });
		if (pathname === HIDDEN) asks.push(who);
		const fault = await faults.get(`${pathname} ${who}`);
		if (typeof fault === 'number') return route.fulfill({ status: fault, json: { code: fault === 401 ? 'unauthorized' : 'unavailable', message: 'x', retryable: fault === 503 } });
		if (pathname.startsWith('/v1/plays/media/')) {
			const file = [...files].find(([song]) => pathname.includes(song))?.[1];
			return await file ? route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } }) : serveFlac(route, audio);
		}
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId } = request.postDataJSON();
			if (refused.has(trackId)) {
				await refused.get(trackId);
				return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'x', retryable: true } });
			}
			plays.push(`${who} plays ${trackId}`);
			return route.fulfill({ json: { sessionBinding: binding(who), playbackSessionId, trackId, playId: 'synthetic_play', durationMs: 14_000 } });
		}
		if (phone.on && pathname === '/v1/me/devices/sync') return route.fulfill({ json: { poll_hint_ms: 1_000, commands: phone.orders.splice(0),
			devices: ([['phone', phone], ['tablet', tablet]] as const).filter(([, { on }]) => on).map(([kind, { track = songs(who, 'Track')[0]!.mbid, paused }]) => ({
				device_id: `${kind}-1`, label: `Synthetic ${kind}`, kind, is_self: false, seen_ago_ms: 0,
				state: track === null ? null : { track_id: track, position_ms: 1_000, paused, volume: 50, state_ago_ms: 0 } })) } });
		const device = pathname === COMMANDS ? phone : pathname === TABLET_COMMANDS ? tablet : undefined;
		if (device?.on) {
			const { kind, args } = request.postDataJSON();
			device.sent.push(kind);
			if (kind === 'transfer') device.moved = args.track_id;
			if (!device.late && (kind === 'pause' || kind === 'play')) device.paused = kind === 'pause';
			return route.fulfill({ status: 202, json: { ok: true } });
		}
		const reply = replies[pathname];
		if (!reply) return route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } });
		return route.fulfill({ headers: { 'x-nntune-session-binding': binding(who) }, json: reply(who) });
	});
	return {
		plays, hides, asks, phone, tablet,
		onlyOne: () => { one = true; },
		refuseStart: (song: string) => {
			const { promise, resolve } = Promise.withResolvers<void>();
			refused.set(song, promise);
			return resolve;
		},
		holdFile: (song: string) => {
			const { promise, resolve } = Promise.withResolvers<404 | undefined>();
			files.set(song, promise);
			return (status?: 404) => resolve(status);
		},
		fail: (path: string, who: Who, status: 401 | 503 = 503) => { faults.set(`${path} ${who}`, status); return () => void faults.delete(`${path} ${who}`); },
		hold: (path: string, who: Who) => {
			const { promise, resolve } = Promise.withResolvers<503 | undefined>();
			faults.set(`${path} ${who}`, promise);
			return (status?: 503) => { faults.delete(`${path} ${who}`); resolve(status); };
		}
	};
}

export async function signIn(page: Page, origin: string, who: Who) {
	await page.goto(`${origin}/auth/magic?token=${who}`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library');
}

export async function switchToB(context: BrowserContext, origin: string) {
	const other = await context.newPage();
	await signIn(other, origin, 'B');
	await other.close();
}

/** Opens `path` as a link in the app does, without a reload. */
export async function follow(page: Page, path: string) {
	await page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		document.body.append(link);
		link.click();
		link.remove();
	}, path);
	await page.waitForURL(`**${path}`);
}

export const main = (page: Page) => page.getByRole('main');
export const row = (page: Page, n: number) => main(page).getByRole('list').getByRole('listitem').filter({ hasText: new RegExp(`Song ${n}(?!\\d)`) }).first();
export const nowPlaying = (page: Page) => page.getByTestId('library-now-playing').first();
export const playButton = (name: (who: Who) => string) => (page: Page, who: Who) => main(page).getByRole('button', { name: `Play ${name(who)}`, exact: true }).click();
export const pressRow = (n: number) => (page: Page) => row(page, n).dblclick();
/** Leaves the list in order, so the hidden first song is the one Shuffle would start on. */
const shuffle = async (page: Page) => {
	await page.evaluate(() => { Math.random = () => 0.999999; });
	await main(page).getByRole('button', { name: 'Shuffle', exact: true }).click();
};
const pageRadio = (name: string) => async (page: Page) => {
	await main(page).getByRole('button', { name: 'More options', exact: true }).first().click();
	await page.getByRole('menuitem', { name, exact: true }).click();
};
const songRadio = async (page: Page) => {
	await row(page, 3).click({ button: 'right' });
	await page.getByRole('menuitem', { name: 'Go to song radio', exact: true }).click();
};

export type Surface = { kind: Kind; path: (who: Who) => string };
export const albumPage: Surface = { kind: 'Album', path: (who) => `/album/${albumId(who)}` };
export const mix: Surface = { kind: 'Mix', path: () => '/made-for-you/daily-1' };
export const hub: Surface = { kind: 'Mix', path: () => '/made-for-you' };
export const artist: Surface = { kind: 'Popular', path: (who) => `/artist/${artistId(who)}` };
export const topSongs: Surface = { kind: 'Chart', path: () => '/browse/charts/songs' };
export const trending: Surface = { kind: 'Trending', path: () => '/browse/new-and-trending' };
export const search: Surface = { kind: 'Search', path: () => '/search?q=synthetic' };
export const track: Surface = { kind: 'Track', path: (who) => `/track/${songs(who, 'Track')[0]!.mbid}` };

export async function expectStarted(page: Page, title: string) {
	await expect(nowPlaying(page)).toContainText(title);
	await expect.poll(() => page.evaluate(() => [...document.querySelectorAll('audio')].some((audio) => !audio.paused))).toBe(true);
}

/** Gives B's hidden list time to arrive. If it never does, the song that starts shows it. */
export type Start = { name: string; at: Surface; press: (page: Page, who: Who) => Promise<void>; plays?: Kind };
export const liked: Surface = { kind: 'Library', path: () => '/library/liked' };
export const library: Surface = { kind: 'Library', path: () => '/library/tracks' };
export const starts = {
	'album Play': { at: albumPage, press: playButton((who) => `${who} Album`) },
	'album Shuffle': { at: albumPage, press: shuffle },
	'album radio': { at: albumPage, press: pageRadio('Go to album radio'), plays: 'Radio' },
	'mix Play': { at: mix, press: playButton(() => 'Daily Mix 1') },
	'Made For You card': { at: hub, press: async (page, who) => { await main(page).getByRole('article').hover(); await playButton(() => 'Daily Mix 1')(page, who); } },
	'artist Play': { at: artist, press: playButton((who) => `${who} Band`) },
	'top songs Play': { at: topSongs, press: playButton(() => 'Top songs') },
	'search song radio': { at: search, press: songRadio, plays: 'Radio' },
	'Library Play': { at: library, press: playButton(() => 'New on NNTune') },
	'Library Shuffle': { at: library, press: shuffle },
	'Liked Songs Play': { at: liked, press: playButton(() => 'Liked Songs') },
	'Liked Songs Shuffle': { at: liked, press: shuffle }
} satisfies Record<string, Omit<Start, 'name'>> as Record<string, Omit<Start, 'name'>>;
export const some = (names: string[]) => names.map((name) => ({ name, ...starts[name]! }));
const NOTICE = 'We couldn’t check your hidden songs, so nothing started. Try again.';
export const notice = (page: Page) => page.getByTestId('toast').filter({ hasText: NOTICE });
export const played = (who: Who, kind: Kind, ...numbers: number[]) => numbers.map((n) => `${who} plays ${songs(who, kind)[n - 1]!.mbid}`);
export const system = (action: string) => (page: Page) => page.evaluate((name) => (window as unknown as { system: Record<string, () => void> }).system[name]!(), action);
export const captureSystemControls = (page: Page) => page.addInitScript(() => {
	const kept: Record<string, unknown> = (window as unknown as { system: Record<string, unknown> }).system = {};
	const set = MediaSession.prototype.setActionHandler;
	MediaSession.prototype.setActionHandler = function (name, handler) { kept[name] = handler; return set.call(this, name, handler); };
});
export const transport = (page: Page, name: string) => page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name, exact: true }).click();
export const sounding = (page: Page) => page.evaluate(() => [...document.querySelectorAll('audio')].some((audio) => !audio.paused));

export const deviceBar = (page: Page) => page.getByRole('region', { name: 'Listening on another device' });

export const [albumStart] = some(['album Play']) as [Start];

/** Picks `device` in the picker, as the member moves playback there. */
export async function moveTo(page: Page, device: 'phone' | 'tablet') {
	await page.locator('[data-testid^="connect-trigger"]:visible').first().click();
	await page.locator('[data-testid^="connect-device"]:visible').filter({ hasText: `Synthetic ${device}` }).click();
}
/** The picker locks its devices while a move is out, for up to 20 seconds. */
export async function moveEnds(page: Page) {
	await expect(page.locator('[data-testid^="connect-picker"]').getByText('Moving playback…')).toHaveCount(0, { timeout: 25_000 });
}
/** B is on an album. Its chart song `n` plays here, or is paused here with the phone playing when `from` is the phone. */
export async function beforeMove(context: BrowserContext, page: Page, origin: string, from: 'here' | 'phone', n = 2) {
	const server = await serve(context, origin, 'populated'), { phone, tablet, plays } = server;
	phone.on = tablet.on = true;
	phone.track = null;
	await signIn(page, origin, 'B');
	await page.goto(origin + topSongs.path('B'));
	await pressRow(n)(page);
	await expectStarted(page, `B Chart Song ${n}`);
	await follow(page, albumPage.path('B'));
	if (from === 'phone') {
		await transport(page, 'Pause');
		phone.starts(songs('B', 'Track')[0]!.mbid);
		await expect(deviceBar(page)).toBeVisible({ timeout: 10_000 });
	}
	await expect(row(page, 1).getByText('Hidden')).toBeVisible();
	plays.length = 0;
	return server;
}
/** Long enough for a few polls, and for whatever a late answer sets off. */
export const settle = (page: Page) => page.waitForTimeout(1_500);
export type Choice = { name: string; press: (page: Page) => Promise<unknown>; title: string };
export const rowChoice: Choice = { name: 'a picked row', press: pressRow(4), title: 'B Album Song 4' };
export const albumChoice: Choice = { name: 'album Play', press: (page) => albumStart.press(page, 'B'), title: 'B Album Song 2' };
export const localPlay: Choice = { name: 'Play', press: (page) => transport(page, 'Play'), title: 'B Chart Song 2' };
export const heard = (page: Page) => page.evaluate(() => (window as unknown as { heard: string[] }).heard);
