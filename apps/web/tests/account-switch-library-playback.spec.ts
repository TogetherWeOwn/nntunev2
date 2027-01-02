import { expect, type BrowserContext, type Page, type Route } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

type Who = 'A' | 'B';
type Kind = 'Picks' | 'Recent' | 'Radio' | 'Suggested';
type Surface = 'playlist' | 'Recently played';
const songs = (who: Who, kind: Kind, numbers = [1, 2]) => numbers.map((n) => {
	const mbid = `${who.toLowerCase().repeat(8)}-000${['Picks', 'Recent', 'Radio', 'Suggested'].indexOf(kind)}-4000-8000-00000000000${n}`;
	return { mbid, track_id: mbid, title: `${who} ${kind} ${n}`, artist: `${who} Band`, artist_mbid: null, release_mbid: null, release: null, year: 2025, duration_ms: 14_000, art_url: null, available: true };
});
const everySong = (['A', 'B'] as const).flatMap((who) => (['Picks', 'Recent', 'Radio', 'Suggested'] as const).flatMap((kind) => songs(who, kind, [1, 2, 3, 4, 5, 6, 7, 8])));
/** Holds both songs of the Picks playlist among six that are on no other page. */
const mixed = (who: Who) => songs(who, 'Picks', [3, 1, 4, 2, 5, 6, 7, 8]);
const playlist = (who: Who) => ({ id: `${who}-picks`, name: `${who} Picks`, description: '', is_public: false, folder_id: null, cover_url: null, track_count: 2, updated_at: 1_700_000_000 });
const binding = (who: Who) => `${who.repeat(42)}A`;
const listed = (who: Who, surface: Surface) => songs(who, surface === 'playlist' ? 'Picks' : 'Recent');
const path = (who: Who, surface: Surface) => surface === 'playlist' ? `/playlist/${who}-picks` : '/library/recent';

/** One browser, one cookie: every reply is for whoever is signed in when the request leaves. */
async function serve(context: BrowserContext, origin: string) {
	const plays: string[] = [];
	const owners = new Map<string, Who>();
	const held = new Map<string, Promise<void>>();
	const [{ body: audio }] = privateStagingAudio();
	const refuse = (route: Route, status: number, code: string) => route.fulfill({ status, json: { code, message: 'x', retryable: false } });
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.route((url) => url.origin === origin && (url.pathname.startsWith('/v1/') || url.pathname === '/api/library'), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url());
		if (pathname === '/v1/auth/magic/finish') {
			const { token } = request.postDataJSON();
			return route.fulfill({ headers: { 'set-cookie': `sid=${token}; Path=/; HttpOnly; SameSite=Lax` }, json: { ok: true, email: `${token}@example.test` } });
		}
		const who = /(?:^|; )sid=([AB])/.exec(await request.headerValue('cookie') ?? '')?.[1] as Who | undefined;
		if (!who) return refuse(route, 401, 'unauthorized');
		if (who === 'A') await held.get(pathname);
		if (pathname.startsWith('/v1/plays/media/')) return serveFlac(route, audio);
		if (pathname === '/v1/me/playlists') return route.fulfill({ json: { folders: [], playlists: [playlist(who)] } });
		if (pathname === `/v1/me/playlists/${who}-picks`) return route.fulfill({ json: { ...playlist(who), track_mbids: songs(who, 'Picks').map(({ mbid }) => mbid) } });
		if (pathname === `/v1/me/playlists/${who}-mixed`) return route.fulfill({ json: { ...playlist(who), id: `${who}-mixed`, name: `${who} Mixed`, track_count: 8, track_mbids: mixed(who).map(({ mbid }) => mbid) } });
		if (pathname === `/v1/me/playlists/${who}-picks/recommendations`) return route.fulfill({ json: { tracks: songs(who, 'Suggested') } });
		if (pathname === '/v1/me/history') return route.fulfill({ json: { items: songs(who, 'Recent').map(({ mbid }, n) => ({ play_id: `${who}_play_${n}`, track_id: mbid, played_at: 1_700_000_000 - n })) } });
		if (pathname === '/v1/library') return route.fulfill({ json: songs(who, 'Recent').map(({ mbid, title }) => ({ id: mbid, recording_mbids: [mbid], title, duration_ms: 14_000 })) });
		if (pathname === '/v1/radio') return route.fulfill({ json: { items: songs(who, 'Radio') } });
		const track = everySong.find(({ mbid }) => pathname === `/v1/tracks/${mbid}`);
		if (track) return route.fulfill({ json: track });
		// Empty, so no library read vouches for the new listener's songs.
		if (pathname === '/api/library') return route.fulfill({ headers: { 'x-nntune-session-binding': binding(who) }, json: [] });
		if (pathname === '/v1/me/likes/session') return route.fulfill({ json: { session_binding: binding(who), items: [] } });
		if (pathname === '/v1/me/hidden') return route.fulfill({ json: { tracks: [], artists: [] } });
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId, play_id: resumed, check } = request.postDataJSON();
			// As the API does: a question starts nothing, and a listener's own play goes on under its id.
			if (check) return route.fulfill({ json: { turnstile: null, playing: false } });
			const own = owners.get(resumed) === who;
			if (!own) plays.push(`${who} plays ${everySong.find(({ mbid }) => mbid === trackId)?.title}`);
			if (resumed && !own) return refuse(route, 404, 'not_found');
			const playId = resumed ?? `play_${owners.size + 1}`;
			owners.set(playId, who);
			return route.fulfill({ json: { sessionBinding: binding(who), playbackSessionId, trackId, playId, durationMs: 14_000 } });
		}
		return refuse(route, 404, 'not_found');
	});
	return {
		plays,
		/** Keeps A's replies from `pathname` waiting until the returned function runs. */
		hold(pathname: string) {
			const gate = Promise.withResolvers<void>();
			held.set(pathname, gate.promise);
			return () => { held.delete(pathname); gate.resolve(); };
		}
	};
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

const missSwitches = (page: Page) => page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
const main = (page: Page) => page.getByRole('main');
const rows = (page: Page, who: Who, surface: Surface) => page.getByRole('list', { name: surface === 'playlist' ? `${who} Picks tracks` : 'Recently played', exact: true }).getByRole('listitem');
const nowPlaying = (page: Page) => page.getByTestId('library-now-playing').first();
const press = (page: Page, name: string) => main(page).getByRole('button', { name, exact: true }).click();
const play = (page: Page, who: Who, surface: Surface) => press(page, surface === 'playlist' ? `Play ${who} Picks` : 'Play');

/** Follows a link inside the app, so the player stays as it is. */
async function follow(page: Page, to: string) {
	await page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		document.body.append(link);
		link.click();
		link.remove();
	}, to);
	await page.waitForURL(`**${to}`);
}

async function open(page: Page, who: Who, surface: Surface) {
	await follow(page, path(who, surface));
	await expect(rows(page, who, surface)).toContainText(listed(who, surface).map(({ title }) => title));
}

const choose = (page: Page, item: string) => page.getByRole('menuitem', { name: item, exact: true }).click();
async function pageMenu(page: Page, item: string) {
	await main(page).getByRole('button', { name: 'More options', exact: true }).first().click();
	await choose(page, item);
}
async function rowMenu(page: Page, title: string, item: string) {
	await main(page).getByRole('listitem').filter({ hasText: title }).click({ button: 'right' });
	await choose(page, item);
}

async function queued(page: Page) {
	const toggle = page.locator('#nt-player-queue');
	if (await toggle.getAttribute('aria-pressed') !== 'true') await toggle.click();
	return (await page.getByTestId('queue-item').allInnerTexts()).map((text) => /[AB] (?:Picks|Recent|Radio|Suggested) \d/.exec(text)?.[0]);
}
const expectQueue = (page: Page, titles: string[]) => expect.poll(() => queued(page)).toEqual(titles);
const titles = (who: Who, kind: Kind) => songs(who, kind).map(({ title }) => title);

test.use({ viewport: { width: 1440, height: 900 } });

for (const surface of ['playlist', 'Recently played'] as const) {
	const kind = surface === 'playlist' ? 'Picks' : 'Recent';
	for (const heard of [true, false]) {
		const when = `switch ${heard ? 'heard' : 'missed'}`;
		for (const before of ['played', 'played nothing'] as const) {
			test(`the listener who signed in from another tab plays their own ${surface} on the first press (${when}, earlier listener ${before})`, async ({ context, page, origin }) => {
				const { plays } = await serve(context, origin);
				if (!heard) await missSwitches(page);
				await signIn(page, origin, 'A');
				await open(page, 'A', surface);
				if (before === 'played') {
					await play(page, 'A', surface);
					await expect(nowPlaying(page)).toContainText(`A ${kind} 1`);
					await expect.poll(() => plays).toEqual([`A plays A ${kind} 1`]);
				}
				const earlier = [...plays];

				await switchToB(context, origin);
				// Recently played has one address, so B leaves the page and comes back.
				await open(page, 'B', surface === 'playlist' ? 'Recently played' : 'playlist');
				await open(page, 'B', surface);
				await play(page, 'B', surface);
				await expect(nowPlaying(page)).toContainText(`B ${kind} 1`);
				await expect.poll(() => plays.slice(earlier.length)).toEqual([`B plays B ${kind} 1`]);
				await expectQueue(page, titles('B', kind));
			});
		}

		for (const [action, start, stops] of [
			['Play', (page: Page) => play(page, 'A', surface), '/v1/me/likes/session'],
			['song radio', (page: Page) => rowMenu(page, `A ${kind} 1`, 'Go to song radio'), '/v1/radio'],
			...(surface === 'playlist' ? [
				['Smart Shuffle', (page: Page) => pageMenu(page, 'Smart Shuffle'), '/v1/radio'],
				['playlist radio', (page: Page) => pageMenu(page, 'Start playlist radio'), '/v1/radio']
			] as const : [])
		] as const) {
			test(`the earlier listener’s ${action} from ${surface}, still waiting at the switch, leaves the new listener’s song and queue alone (${when})`, async ({ context, page, origin }) => {
				const { plays, hold } = await serve(context, origin);
				if (!heard) await missSwitches(page);
				await signIn(page, origin, 'A');
				await open(page, 'A', surface);
				const release = hold(stops);
				const waiting = page.waitForRequest(`**${stops}*`);
				await start(page);
				await waiting;

				await switchToB(context, origin);
				await open(page, 'B', surface === 'playlist' ? 'Recently played' : 'playlist');
				await open(page, 'B', surface);
				await play(page, 'B', surface);
				await expect(nowPlaying(page)).toContainText(`B ${kind} 1`);
				await expectQueue(page, titles('B', kind));
				release();
				await page.waitForTimeout(500);
				await expect(nowPlaying(page)).toContainText(`B ${kind} 1`);
				await expectQueue(page, titles('B', kind));
				expect(plays).toEqual([`B plays B ${kind} 1`]);
			});
		}
	}

	test(`every way to start or queue a song works from ${surface} after an earlier listener played`, async ({ context, page, origin }) => {
		test.slow();
		const { plays } = await serve(context, origin);
		await missSwitches(page);
		await signIn(page, origin, 'A');
		const [first, second] = titles('B', kind) as [string, string];
		/** Each action, what the queue panel lists from the current song on, in any order, and the songs it may start. */
		const starts: [string, (page: Page) => Promise<void>, string[], string[]][] = [
			['pick', (page) => press(page, `2. Play ${second}`), [second], [second]],
			['shuffle', (page) => press(page, 'Shuffle'), [first, second], [first, second]],
			['song radio', (page) => rowMenu(page, first, 'Go to song radio'), titles('B', 'Radio'), titles('B', 'Radio')],
			...(surface === 'playlist' ? [
				['Smart Shuffle', (page) => pageMenu(page, 'Smart Shuffle'), [first, second], [first, second]],
				['playlist radio', (page) => pageMenu(page, 'Start playlist radio'), titles('B', 'Radio'), titles('B', 'Radio')],
				['recommended', (page) => press(page, 'Play B Suggested 1'), ['B Suggested 1'], ['B Suggested 1']],
				['Add to queue', (page) => rowMenu(page, second, 'Add to queue'), [second], []],
				['Play next', (page) => rowMenu(page, second, 'Play next'), [second], []]
			] satisfies [string, (page: Page) => Promise<void>, string[], string[]][] : [])
		];
		for (const [name, start, queue, started] of starts) await test.step(name, async () => {
			await signIn(page, origin, 'A');
			await open(page, 'A', surface);
			plays.length = 0;
			await play(page, 'A', surface);
			await expect.poll(() => plays).toEqual([`A plays A ${kind} 1`]);
			await switchToB(context, origin);
			await open(page, 'B', surface === 'playlist' ? 'Recently played' : 'playlist');
			await open(page, 'B', surface);
			await start(page);
			await expect.poll(async () => (await queued(page)).sort()).toEqual(queue);
			if (!started.length) return expect(plays).toHaveLength(1);
			await expect.poll(() => plays).toHaveLength(2);
			expect(started.map((title) => `B plays ${title}`)).toContain(plays[1]);
			await expect(nowPlaying(page)).toContainText(plays[1]!.replace('B plays ', ''));
		});
	});

	test(`Play on ${surface} left open across a missed switch plays nothing of the earlier listener’s and loads the page again`, async ({ context, page, origin }) => {
		const { plays } = await serve(context, origin);
		await missSwitches(page);
		await signIn(page, origin, 'A');
		await open(page, 'A', surface);
		await switchToB(context, origin);
		await play(page, 'A', surface);
		if (surface === 'playlist') {
			await expect(main(page)).toContainText('We couldn’t find that playlist');
			await open(page, 'B', surface);
		} else await expect(rows(page, 'B', surface)).toContainText(titles('B', kind));
		await expect(nowPlaying(page)).toHaveCount(0);
		expect(plays).toEqual([]);

		await play(page, 'B', surface);
		await expect(nowPlaying(page)).toContainText(`B ${kind} 1`);
		await expect.poll(() => plays).toEqual([`B plays B ${kind} 1`]);
		await expectQueue(page, titles('B', kind));
	});
}

for (const heard of [true, false]) {
	test(`going straight from the earlier listener’s playlist to the new listener’s plays it on the first press (switch ${heard ? 'heard' : 'missed'})`, async ({ context, page, origin }) => {
		const { plays } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await open(page, 'A', 'playlist');
		await play(page, 'A', 'playlist');
		await expect.poll(() => plays).toEqual(['A plays A Picks 1']);
		await switchToB(context, origin);
		await open(page, 'B', 'playlist');
		await play(page, 'B', 'playlist');
		await expect(nowPlaying(page)).toContainText('B Picks 1');
		await expectQueue(page, titles('B', 'Picks'));
		expect(plays.slice(1)).toEqual(['B plays B Picks 1']);
	});
}

/** Opens a playlist that shares songs with the one on screen, and keeps one of its other songs from loading. */
async function openMixedWhileLoading(page: Page, hold: (pathname: string) => () => void) {
	const pathname = `/v1/tracks/${mixed('A').at(-1)!.mbid}`;
	const release = hold(pathname), waiting = page.waitForRequest(`**${pathname}`);
	await follow(page, '/playlist/A-mixed');
	await waiting;
	await expect(main(page)).toHaveAttribute('aria-busy', 'true');
	return release;
}
const button = (page: Page, name: string) => main(page).getByRole('button', { name, exact: true });

for (const action of ['Play A Mixed', 'Shuffle'] as const) {
	test(`${action} waits for a playlist that shares songs with the last one, then one press queues all of it`, async ({ context, page, origin }) => {
		const { plays, hold } = await serve(context, origin);
		await signIn(page, origin, 'A');
		await open(page, 'A', 'playlist');
		const release = await openMixedWhileLoading(page, hold);
		await expect(button(page, 'Play A Mixed')).toBeDisabled();
		await expect(button(page, 'Shuffle')).toBeDisabled();
		release();
		await expect(button(page, 'Play A Mixed')).toBeEnabled();
		await expect(button(page, 'Shuffle')).toBeEnabled();

		await press(page, action);
		await expect.poll(() => plays).toHaveLength(1);
		const all = mixed('A').map(({ title }) => title);
		if (action === 'Shuffle') await expect.poll(async () => (await queued(page)).sort()).toEqual([...all].sort());
		else await expectQueue(page, all);
		const [first] = await queued(page);
		expect(plays).toEqual([`A plays ${first}`]);
		await expect(nowPlaying(page)).toContainText(first!);
	});
}

test('Pause keeps working while a playlist that holds the playing song loads', async ({ context, page, origin }) => {
	const { plays, hold } = await serve(context, origin);
	await signIn(page, origin, 'A');
	await open(page, 'A', 'playlist');
	await play(page, 'A', 'playlist');
	await expect(button(page, 'Pause')).toBeVisible();
	const release = await openMixedWhileLoading(page, hold);
	const paused = () => page.locator('audio').evaluateAll((all) => all.every((audio) => (audio as HTMLAudioElement).paused));
	expect(await paused()).toBe(false);
	await button(page, 'Pause').click({ timeout: 5_000 });
	await expect(button(page, 'Play A Mixed')).toBeVisible();
	expect(await paused()).toBe(true);

	release();
	await press(page, 'Play A Mixed');
	await expect(button(page, 'Pause')).toBeVisible();
	expect(await paused()).toBe(false);
	await expect(nowPlaying(page)).toContainText('A Picks 1');
	expect(plays).toEqual(['A plays A Picks 1']);
});

test('an open playlist and its unsaved details stay when another tab of the same listener is refused the library', async ({ context, page, origin }) => {
	await serve(context, origin);
	await context.route('**/api/library', (route) => route.fulfill({ status: 403, json: { code: 'forbidden', message: 'x', retryable: false } }));
	await signIn(page, origin, 'A');
	await open(page, 'A', 'playlist');
	await pageMenu(page, 'Edit details');
	const name = page.getByRole('dialog', { name: 'Edit details' }).getByLabel('Name');
	await name.fill('Not saved yet');
	const heard = page.evaluate(() => new Promise<void>((resolve) => addEventListener('storage', ({ key, newValue }) => { if (key === 'nntune.library.auth-transition.v1' && newValue) resolve(); })));
	await (await context.newPage()).goto(`${origin}/search`);
	await heard;
	await page.waitForTimeout(500);
	await expect(name).toHaveValue('Not saved yet');
	await expect(main(page)).toContainText('A Picks 1');
});

test('Pause survives reopening a playlist while its confirmed edition loads', async ({ context, page, origin }) => {
	await serve(context, origin);
	const release_mbid = 'aaaaaaaa-0005-4000-8000-000000000001';
	const tracks = songs('A', 'Picks').map((song, i) => ({ ...song, release_mbid, release: 'A Album', medium_no: 1, track_no: i + 1 }));
	const entries = tracks.map(({ mbid, medium_no, track_no }) => ({ id: mbid, track_mbid: mbid, release_mbid, place: { medium_no, track_no } }));
	await context.route(url => url.pathname === '/v1/me/playlists/A-picks', route => route.fulfill({ json: { ...playlist('A'), entries, track_mbids: entries.map(entry => entry.id) } }));
	const album = { mbid: release_mbid, release_mbid, title: 'A Album', type: 'Album', year: 2025, artist: 'A Band', artist_mbid: null, art_url: null };
	const url = `**/v1/release-groups/${release_mbid}`;
	await context.route(url, route => route.fulfill({ json: { album, tracks, versions: [] } }));
	await signIn(page, origin, 'A');
	await open(page, 'A', 'playlist');
	await play(page, 'A', 'playlist');
	await expect(button(page, 'Pause')).toBeVisible();
	await open(page, 'A', 'Recently played');
	const gate = Promise.withResolvers<void>();
	await context.route(url, async route => { await gate.promise; await route.fallback(); });
	try {
		const pending = page.waitForRequest(url);
		await follow(page, path('A', 'playlist'));
		await pending;
		await expect(button(page, 'Pause')).toBeVisible();
		await press(page, 'Pause');
		await expect(button(page, 'Play A Picks')).toBeDisabled();
	} finally {
		gate.resolve();
	}
	await expect(button(page, 'Play A Picks')).toBeEnabled();
});
