import { expect, type BrowserContext, type Page } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

type Who = 'A' | 'B';
const songs = (who: Who) => [1, 2, 3].map((n) => {
	const mbid = `${who.toLowerCase().repeat(8)}-0000-4000-8000-00000000000${n}`;
	return { mbid, track_id: mbid, title: `${who} Song ${n}`, artist: `${who} Band`, artist_mbid: null, release_mbid: null, release: null, year: 2025, duration_ms: 14_000, art_url: null, available: true };
});
const daylist = (who: Who) => ({ slot: '2026-01-01-morning', part: 'morning', title: 'Thursday morning', subtitle: `For ${who}`, tracks: songs(who), reason: null });
const binding = (who: Who) => `${who.repeat(42)}A`;

/** One browser, one cookie: every reply is for whoever is signed in when the request leaves. */
async function serve(context: BrowserContext, origin: string) {
	const plays: { who: Who; song: string }[] = [];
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
		if (pathname.startsWith('/v1/plays/media/')) return serveFlac(route, audio);
		if (pathname === '/v1/me/daylist') return route.fulfill({ json: daylist(who) });
		if (pathname === '/v1/me/likes/session') return route.fulfill({ json: { session_binding: binding(who), items: [] } });
		if (pathname === '/v1/me/hidden') return route.fulfill({ json: { tracks: [], artists: [] } });
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId } = request.postDataJSON();
			plays.push({ who, song: trackId });
			return route.fulfill({ json: { sessionBinding: binding(who), playbackSessionId, trackId, playId: 'synthetic_play', durationMs: 14_000 } });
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

const list = (page: Page) => page.getByRole('list', { name: 'Thursday morning songs' }).getByRole('listitem');
const play = (page: Page) => page.getByRole('main').getByRole('button', { name: 'Play Thursday morning', exact: true }).click();

test.use({ viewport: { width: 1440, height: 900 } });

for (const heard of [true, false]) {
	for (const how of ['in-app Back', 'Play on the open list', 'reload'] as const) {
		test(`the listener who signed in from another tab plays their own Daylist after ${how} (${heard ? 'switch heard' : 'switch missed'})`, async ({ context, page, origin }) => {
			const plays = await serve(context, origin);
			if (!heard) await page.addInitScript(() => addEventListener('storage', (event) => event.stopImmediatePropagation(), true));
			await signIn(page, origin, 'A');
			await page.goto(`${origin}/daylist`);
			await expect(list(page).first()).toContainText('A Song 1');

			const other = await context.newPage();
			await signIn(other, origin, 'B');
			await other.close();

			if (how === 'reload') await page.reload();
			else if (how === 'in-app Back') {
				await page.locator('a[href="/search"]').first().click();
				await page.waitForURL('**/search');
				await page.goBack();
			} else await play(page);
			await expect(list(page).first()).toContainText('B Song 1');
			expect(plays).toEqual([]);

			await play(page);
			await expect(page.getByTestId('library-now-playing').first()).toContainText('B Song 1');
			await expect.poll(() => plays).toEqual([{ who: 'B', song: songs('B')[0]!.mbid }]);
			await expect(page.locator('body')).not.toContainText('A Song');
		});
	}
}
