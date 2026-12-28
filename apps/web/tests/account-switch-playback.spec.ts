import { expect, type BrowserContext, type Page, type Route } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

type Who = 'A' | 'B';
const id = (who: Who, kind: number, n: number) => `${who.toLowerCase().repeat(8)}-000${kind}-4000-8000-00000000000${n}`;
const album = (who: Who) => ({ mbid: id(who, 1, 0), release_mbid: id(who, 2, 0), title: `${who} Album`, type: 'Album', year: 2025, artist: `${who} Band`, artist_mbid: null, art_url: null });
const song = (who: Who, title: string, n: number) => ({
	mbid: id(who, 3, n), track_id: id(who, 3, n), title: `${who} ${title}`, artist: `${who} Band`, artist_mbid: null, release_mbid: id(who, 2, 0), release: `${who} Album`,
	year: 2025, duration_ms: 14_000, medium_no: 1, track_no: n, art_url: null, available: true
});
const mixSongs = (who: Who) => [1, 2].map((n) => song(who, `Mix Song ${n}`, n));
const albumSongs = (who: Who) => [3, 4].map((n) => song(who, `Album Song ${n - 2}`, n));
const radioSongs = (who: Who) => [5, 6].map((n) => song(who, `Radio Song ${n - 4}`, n));
const binding = (who: Who) => `${who.repeat(42)}A`;

/** One browser, one cookie: every reply is for whoever is signed in when the request leaves. */
async function serve(context: BrowserContext, origin: string, library: 'empty' | 'populated' = 'empty') {
	const plays: string[] = [];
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
		if (pathname === '/v1/me/mixes') {
			return route.fulfill({ json: { generated_for: '2026-01-01', week: '2026-W01', reason: null, mixes: [{ id: 'daily-1', kind: 'daily', title: 'Daily Mix 1', subtitle: `For ${who}`, tracks: mixSongs(who), missing: [] }] } });
		}
		const asked = (['A', 'B'] as const).find((name) => [album(name).mbid, album(name).release_mbid].includes(pathname.split('/')[3] ?? ''));
		if (pathname.startsWith('/v1/release-groups/') && asked) return route.fulfill({ json: { album: album(asked), tracks: albumSongs(asked), versions: [] } });
		if (pathname === '/v1/radio') return route.fulfill({ json: { items: radioSongs(who) } });
		if (pathname === '/api/library') {
			return route.fulfill({ headers: { 'x-nntune-session-binding': binding(who) }, json: library === 'empty' ? [] : [{ id: id(who, 3, 9), title: `${who} Library Song`, duration_ms: 14_000 }] });
		}
		if (pathname === '/v1/me/likes/session') return route.fulfill({ json: { session_binding: binding(who), items: [] } });
		if (pathname === '/v1/me/hidden') return route.fulfill({ json: { tracks: [], artists: [] } });
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId } = request.postDataJSON();
			plays.push(`${who} plays ${trackId}`);
			return route.fulfill({ json: { sessionBinding: binding(who), playbackSessionId, trackId, playId: 'synthetic_play', durationMs: 14_000 } });
		}
		return refuse(route, 404, 'not_found');
	});
	return {
		plays,
		/** Keeps A's replies from `path` waiting until the returned function runs. */
		hold(path: string) {
			const gate = Promise.withResolvers<void>();
			held.set(path, gate.promise);
			return () => { held.delete(path); gate.resolve(); };
		}
	};
}

async function signIn(page: Page, origin: string, who: Who) {
	await page.goto(`${origin}/auth/magic?token=${who}`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library');
}

/** Holds back the scripts the page asks for while `press` runs, as a slow connection would. */
async function pressBeforeScripts(page: Page, press: () => Promise<void>) {
	const gate = Promise.withResolvers<void>();
	const asked = Promise.withResolvers<void>();
	let holding = true;
	await page.route('**/_app/**/*.js', async (route) => {
		if (holding) { asked.resolve(); await gate.promise; }
		await route.fallback();
	});
	await press();
	await asked.promise;
	holding = false;
	return () => gate.resolve();
}

async function switchToB(context: BrowserContext, origin: string) {
	const other = await context.newPage();
	await signIn(other, origin, 'B');
	await other.close();
}

const main = (page: Page) => page.getByRole('main');
const rows = (page: Page, list: string) => page.getByRole('list', { name: `${list} tracks` }).getByRole('listitem');
const play = (page: Page, name: string) => main(page).getByRole('button', { name: `Play ${name}`, exact: true }).click();
const nowPlaying = (page: Page) => page.getByTestId('library-now-playing').first();

async function pageMenu(page: Page, item: string) {
	await main(page).getByRole('button', { name: 'More options', exact: true }).first().click();
	await page.getByRole('menuitem', { name: item, exact: true }).click();
}

async function expectQueue(page: Page, songs: { title: string }[]) {
	const toggle = page.locator('#nt-player-queue');
	if (await toggle.getAttribute('aria-pressed') !== 'true') await toggle.click();
	const queued = page.getByTestId('queue-item');
	await expect(queued).toHaveCount(songs.length);
	await expect(queued).toContainText(songs.map(({ title }) => title));
}

async function openMix(page: Page, origin: string, who: Who) {
	await page.goto(`${origin}/made-for-you/daily-1`);
	await expect(rows(page, 'Daily Mix 1').first()).toContainText(`${who} Mix Song 1`);
}

async function openAlbumFromMix(page: Page, who: Who) {
	await rows(page, 'Daily Mix 1').first().getByRole('link', { name: `${who} Album` }).click();
	await expect(rows(page, `${who} Album`).first()).toContainText(`${who} Album Song 1`);
}

/** Liked Songs reads the library. Back returns without a reload. */
async function readLibraryAndReturn(page: Page) {
	const read = page.waitForResponse('**/v1/me/likes/session');
	await page.locator('a[href="/library/liked"]').first().click();
	await page.waitForURL('**/library/liked');
	await read;
	await page.goBack();
}

const missSwitches = (page: Page) => page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));

test.use({ viewport: { width: 1440, height: 900 } });

for (const heard of [true, false]) {
	for (const target of ['album', 'mix'] as const) {
		for (const library of ['empty', 'populated'] as const) {
			test(`the listener who signed in from another tab plays their own ${target} on the first press (switch ${heard ? 'heard' : 'missed'}, ${library} library)`, async ({ context, page, origin }) => {
				const { plays } = await serve(context, origin, library);
				if (!heard) await missSwitches(page);
				await signIn(page, origin, 'A');
				await openMix(page, origin, 'A');
				await play(page, 'Daily Mix 1');
				await expect(nowPlaying(page)).toContainText('A Mix Song 1');
				await expect.poll(() => plays).toHaveLength(1);

				await switchToB(context, origin);
				await readLibraryAndReturn(page);
				await expect(rows(page, 'Daily Mix 1').first()).toContainText('B Mix Song 1');
				if (target === 'album') await openAlbumFromMix(page, 'B');
				expect(plays).toHaveLength(1);

				await play(page, target === 'album' ? 'B Album' : 'Daily Mix 1');
				const songs = target === 'album' ? albumSongs('B') : mixSongs('B');
				await expect(nowPlaying(page)).toContainText(songs[0]!.title);
				await expect.poll(() => plays.slice(1)).toEqual([`B plays ${songs[0]!.mbid}`]);
				await expectQueue(page, songs);
			});
		}
	}
}

for (const target of ['album', 'mix', 'hub'] as const) {
	test(`an open ${target} page loads for the listener who signed in from another tab, and plays on the first press`, async ({ context, page, origin }) => {
		const { plays } = await serve(context, origin);
		await context.route('**/v1/auth/magic/finish', async (route) => { await new Promise((done) => setTimeout(done, 400)); await route.fallback(); });
		await signIn(page, origin, 'A');
		await openMix(page, origin, 'A');
		if (target === 'album') await openAlbumFromMix(page, 'A');
		if (target === 'hub') await pageMenu(page, 'All Made For You mixes');
		const card = main(page).getByRole('article');
		if (target === 'hub') await expect(card).toContainText('For A');

		const loaded = page.waitForResponse(async (response) => /^\/v1\/(me\/mixes|release-groups\/)/.test(new URL(response.url()).pathname) && ((await response.request().headerValue('cookie')) ?? '').includes('sid=B'));
		await switchToB(context, origin);
		await loaded;
		if (target === 'mix') await expect(rows(page, 'Daily Mix 1').first()).toContainText('B Mix Song 1');
		if (target === 'hub') {
			await expect(card).toContainText('For B');
			await card.hover();
		}
		await play(page, target === 'album' ? 'A Album' : 'Daily Mix 1');
		const songs = target === 'album' ? albumSongs('A') : mixSongs('B');
		await expect.poll(() => plays).toEqual([`B plays ${songs[0]!.mbid}`]);
		await expectQueue(page, songs);
	});
}

for (const [target, name, press] of [
	['album', 'Add to queue', (page: Page) => pageMenu(page, 'Add to queue')],
	['mix', 'Play', (page: Page) => play(page, 'Daily Mix 1')]
] as const) {
	test(`${name} on the ${target} page left open across a missed switch loads it for the new listener and queues nothing`, async ({ context, page, origin }) => {
		const { plays } = await serve(context, origin);
		await missSwitches(page);
		await signIn(page, origin, 'A');
		await openMix(page, origin, 'A');
		if (target === 'album') await openAlbumFromMix(page, 'A');
		await switchToB(context, origin);

		const loaded = page.waitForResponse(target === 'album' ? '**/v1/release-groups/*' : '**/v1/me/mixes');
		await press(page);
		await loaded;
		const songs = target === 'album' ? albumSongs('A') : mixSongs('B');
		await expect(rows(page, target === 'album' ? 'A Album' : 'Daily Mix 1').first()).toContainText(songs[0]!.title);
		await expect(nowPlaying(page)).toHaveCount(0);
		expect(plays).toEqual([]);

		await press(page);
		await expectQueue(page, songs);
		await expect.poll(() => plays).toEqual(target === 'album' ? [] : [`B plays ${songs[0]!.mbid}`]);
	});
}

for (const [name, heard, hold] of [
	['Add to queue', false, async (page, held) => { const release = held('/v1/me/likes/session'); await pageMenu(page, 'Add to queue'); return release; }],
	['Go to album radio', true, (page) => pressBeforeScripts(page, () => pageMenu(page, 'Go to album radio'))]
] satisfies [string, boolean, (page: Page, held: (path: string) => () => void) => Promise<() => void>][]) {
	test(`the earlier listener’s ${name}, still waiting at a ${heard ? 'heard' : 'missed'} switch, leaves the new listener’s queue alone`, async ({ context, page, origin }) => {
		const { plays, hold: held } = await serve(context, origin);
		if (!heard) await missSwitches(page);
		await signIn(page, origin, 'A');
		await openMix(page, origin, 'A');
		await openAlbumFromMix(page, 'A');
		const release = await hold(page, held);

		await switchToB(context, origin);
		await page.goBack();
		await expect(rows(page, 'Daily Mix 1').first()).toContainText('B Mix Song 1');
		await openAlbumFromMix(page, 'B');
		await pageMenu(page, 'Add to queue');
		await expectQueue(page, albumSongs('B'));
		release();
		await page.waitForTimeout(500);
		await expectQueue(page, albumSongs('B'));
		expect(plays.filter((line) => line.startsWith('A'))).toEqual([]);

		await pageMenu(page, 'Go to album radio');
		await expect(nowPlaying(page)).toContainText('B Radio Song 1');
	});
}
