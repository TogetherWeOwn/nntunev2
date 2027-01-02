import { expect, type Browser, type BrowserContext } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

const LIBRARY_PAGE = 50;
const binding = 'A'.repeat(43);
const [{ body: audio }] = privateStagingAudio();
const uuid = (kind: string, n: number) => `${kind.repeat(8)}-0000-4000-8000-${String(n).padStart(12, '0')}`;
const song = (n: number, title: string) => ({ trackId: uuid('a', n), mbid: uuid('b', n), title });
type Song = ReturnType<typeof song>;

const beforeMidnight = song(1, 'Before Midnight');
const afterMidnight = song(2, 'After Midnight');

/** What the API keeps when the browser closes: the library, newest first, and the plays it delivered. */
function account() {
	const library: Song[] = [afterMidnight, beforeMidnight];
	const history: { play_id: string; track_id: string; recording_mbid: string; played_at: number }[] = [];
	let now = 0;
	const libraryPage = () => library.slice(0, LIBRARY_PAGE).map(({ trackId, mbid, title }) => ({
		id: trackId, occurrence_key: `private:${trackId}`, recording_mbids: [mbid], title, artist: 'Synthetic Band', duration_ms: 14_000
	}));

	async function serve(context: BrowserContext, origin: string) {
		await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
		await context.route((url) => url.origin === origin && (url.pathname.startsWith('/v1/') || url.pathname === '/api/library'), async (route) => {
			const { pathname } = new URL(route.request().url());
			const json = (body: unknown) => route.fulfill({ headers: { 'x-nntune-session-binding': binding }, json: body });
			if (pathname === '/v1/me/likes/session') return json({ session_binding: binding, items: [] });
			if (pathname === '/v1/library' || pathname === '/api/library') return json(libraryPage());
			if (pathname === '/v1/me/history') return json({ items: [...history].reverse() });
			if (pathname === '/v1/me/hidden') return json({ artists: [], tracks: [] });
			if (pathname === '/v1/plays') {
				const { track_id: trackId, session_id: playbackSessionId } = route.request().postDataJSON();
				return json({ sessionBinding: binding, playbackSessionId, trackId, playId: `play_${history.length}`, durationMs: 14_000 });
			}
			const media = library.find(({ trackId }) => pathname.startsWith(`/v1/plays/media/${trackId}/`));
			if (media) {
				const play_id = pathname.split('/').at(-1)!;
				if (!history.some((play) => play.play_id === play_id)) {
					history.push({ play_id, track_id: media.trackId, recording_mbid: media.mbid, played_at: Math.floor(now / 1000) });
				}
				return serveFlac(route, audio);
			}
			const found = library.find(({ mbid }) => pathname === `/v1/tracks/${mbid}`);
			if (found) return json({
				mbid: found.mbid, track_id: found.trackId, title: found.title, artist: 'Synthetic Band', artist_mbid: null, release_mbid: null,
				release: null, year: null, duration_ms: 14_000, medium_no: 1, track_no: 1, art_url: null, available: true
			});
			return route.fulfill({ status: 404, json: { code: 'not_found', message: 'not found', retryable: false } });
		});
	}

	return {
		history,
		publish: (count: number) => { library.unshift(...Array.from({ length: count }, (_, n) => song(100 + n, `New Song ${n + 1}`))); },
		/** A new browser with nothing stored, in `timezoneId` at `time`. */
		async open(browser: Browser, origin: string, timezoneId: string, time: string) {
			const context = await browser.newContext({ baseURL: origin, locale: 'en-US', timezoneId, serviceWorkers: 'block', viewport: { width: 1600, height: 900 } });
			await serve(context, origin);
			const page = await context.newPage();
			const setTime = async (at: string) => { now = Date.parse(at); await page.clock.setFixedTime(now); };
			await setTime(time);
			const nowPlaying = page.getByTestId('library-now-playing').first();
			const player = page.locator('audio').first();
			return {
				context, page, setTime,
				rows: page.getByRole('main').getByRole('list', { name: 'Recently played' }).getByRole('listitem'),
				async play({ title, trackId }: Song) {
					await page.getByRole('main').getByRole('button', { name: new RegExp(`^\\d+\\. Play ${title}$`) }).first().click();
					await expect(nowPlaying).toContainText(title);
					await expect(player).toHaveAttribute('src', new RegExp(`/v1/plays/media/${trackId}/`));
					await expect.poll(() => player.evaluate((node: HTMLAudioElement) => !node.paused && node.currentTime > 0.1)).toBe(true);
				}
			};
		}
	};
}

for (const published of [0, LIBRARY_PAGE]) {
	test(`yesterday's songs are found and replayed in another time zone after ${published} new songs`, async ({ browser, origin }) => {
		const listener = account();

		const evening = await listener.open(browser, origin, 'America/Los_Angeles', '2026-01-14T23:59:50-08:00');
		await evening.page.goto('/library/tracks');
		await evening.play(beforeMidnight);
		await evening.setTime('2026-01-15T00:00:20-08:00');
		await evening.play(afterMidnight);
		await evening.page.goto('/library/recent');
		await expect(evening.rows).toHaveText([/After Midnight.*Jan 15, 2026/s, /Before Midnight.*Jan 14, 2026/s]);
		await evening.context.close();

		listener.publish(published);

		const morning = await listener.open(browser, origin, 'Asia/Tokyo', '2026-01-16T08:00:00+09:00');
		await morning.page.goto('/library/recent');
		await expect(morning.rows).toHaveText([/After Midnight.*Jan 15, 2026/s, /Before Midnight.*Jan 15, 2026/s]);
		await morning.play(beforeMidnight);
		await morning.play(afterMidnight);
		expect(listener.history.map(({ track_id }) => track_id)).toEqual(
			[beforeMidnight, afterMidnight, beforeMidnight, afterMidnight].map(({ trackId }) => trackId)
		);
		await morning.context.close();
	});
}
