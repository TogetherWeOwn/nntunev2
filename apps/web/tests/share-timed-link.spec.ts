import { expect, type Page, type Request, type Route } from '@playwright/test';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import * as library from './helpers/library-page.js';
import { serveRangedAudio, test } from './helpers/private-music-fixture.js';

const SECONDS = 120;
const mbid = '40000000-0000-4000-8000-000000000001';
const song = {
	mbid, track_id: '50000000-0000-4000-8000-000000000001', title: 'Harbor Song', artist: 'Rope Walk', artist_mbid: null,
	release_mbid: null, release: null, year: 2019, duration_ms: SECONDS * 1000, art_url: null, available: true
};
// `/api/library` lists only the 50 newest songs.
const newest = Array.from({ length: 50 }, (_, n) => ({ id: `60000000-0000-4000-8000-${String(n).padStart(12, '0')}`, title: `New Song ${n}`, duration_ms: 60_000 }));

function silentWav() {
	const rate = 8_000, wav = Buffer.alloc(44 + rate * 2 * SECONDS);
	wav.write('RIFF', 0); wav.writeUInt32LE(wav.length - 8, 4); wav.write('WAVEfmt ', 8);
	wav.writeUInt32LE(16, 16); wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22); wav.writeUInt32LE(rate, 24);
	wav.writeUInt32LE(rate * 2, 28); wav.writeUInt16LE(2, 32); wav.writeUInt16LE(16, 34);
	wav.write('data', 36); wav.writeUInt32LE(wav.length - 44, 40);
	return wav;
}

test.use({
	privateMediaMiddleware: async ({}, use) => {
		await use((request, response, next) => {
			if (request.url !== `/v1/share/track/${mbid}`) return next();
			response.setHeader('content-type', 'application/json');
			response.end(JSON.stringify({ kind: 'track', mbid, title: song.title, artist: song.artist, album: null, year: 2019, art_url: '/v1/art/placeholder' }));
		});
	}
});

const listedSong = { id: song.track_id, title: song.title, duration_ms: song.duration_ms };
const time = (page: Page) => page.getByTestId('audio-player').evaluate((element: HTMLAudioElement) => element.currentTime);
const pagePlay = (page: Page) => page.getByRole('button', { name: 'Play Harbor Song', exact: true });

async function signIn(page: Page, origin: string, listed = newest) {
	const audio = silentWav();
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => listed, playableTrackId: (id) => (id === song.track_id ? id : undefined),
		durationMsFor: () => song.duration_ms, audio: (route) => serveRangedAudio(route, audio, 'audio/wav')
	});
	await fixture.signIn();
	await page.route(`${origin}/v1/tracks/${mbid}`, (route) => route.fulfill({ json: song }));
}

for (const [name, listed] of [['is not one of the newest songs', newest], ['is one of the newest songs', [listedSong, ...newest.slice(1)]]] as const) {
	test(`a song shared at a time opens and plays from there when it ${name}`, async ({ page, origin }) => {
		await signIn(page, origin, [...listed]);
		await page.goto(`${origin}/s/track/${mbid}?t=90`);
		await expect(page).toHaveURL(`${origin}/track/${mbid}?t=90`);
		await expect(page.getByTestId('library-now-playing')).toContainText(song.title);
		await expect(page.getByText('That link does not match a song here.')).toHaveCount(0);
		await expect(page.getByTestId('audio-player')).toHaveCount(0);
		await page.getByTestId('player-bar').getByRole('button', { name: 'Play', exact: true }).click();
		await expect.poll(() => time(page)).toBeGreaterThanOrEqual(90);
		expect(await time(page)).toBeLessThan(100);
	});
}

for (const listed of [true, false]) {
	test(`opening a timed song ${listed ? 'in' : 'outside'} the Library preserves the saved queue through reload`, async ({ page, origin }) => {
		const items = [listed ? listedSong : newest[0]!, newest[1]!, newest[2]!];
		await signIn(page, origin, items);
		await page.goto(`${origin}/library/tracks`);
		const order = [items[0]!.title, 'New Song 2', 'New Song 1'];
		for (const title of order) await library.queueSong(page.getByTestId('library-item').filter({ hasText: title }));
		const queue = page.getByTestId('queue-item');
		await expect(queue).toContainText(order);

		await page.goto(`${origin}/s/track/${mbid}?t=90`);
		await expect(page.getByTestId('library-now-playing')).toContainText(song.title);
		if (listed) {
			await library.openQueue(page);
			await expect(queue).toContainText(order);
			await expect(library.nextButton(page)).toBeEnabled();
		}
		await library.visitNewSongs(page);
		await expect(page.getByTestId('library-item')).toHaveCount(3);
		await page.reload();
		await expect(page.getByTestId('library-item')).toHaveCount(3);
		await expect(page.getByTestId('library-now-playing')).toContainText(order[0]!);
		await library.openQueue(page);
		await expect(queue).toContainText(order);
	});
}

async function openDuringVerification(page: Page, origin: string) {
	await signIn(page, origin);
	const held = Promise.withResolvers<Route>();
	const settled = Promise.withResolvers<void>();
	let waiting = true;
	await page.route(`${origin}/v1/me/likes/session`, (check) => {
		if (!waiting || !page.url().startsWith(`${origin}/track/`)) return check.fallback();
		waiting = false;
		const request = check.request();
		const settle = (candidate: Request) => {
			if (candidate !== request) return;
			page.off('requestfinished', settle);
			page.off('requestfailed', settle);
			settled.resolve();
		};
		page.on('requestfinished', settle);
		page.on('requestfailed', settle);
		held.resolve(check);
	});
	await page.goto(`${origin}/s/track/${mbid}?t=90`);
	const check = await held.promise;
	return async (status = 200) => {
		if (status === 503) await check.fulfill({ status, json: { code: 'unavailable', message: 'busy', retryable: true } });
		else await check.fallback();
		await settled.promise;
		await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
	};
}

test('leaving during verification keeps the abandoned song out of the player', async ({ page, origin }) => {
	const finish = await openDuringVerification(page, origin);
	await page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true }).click();
	await page.waitForURL('**/home');
	await finish();
	await expect(page.getByTestId('library-now-playing')).toHaveCount(0);
});

test('early page Play uses the shared time and late verification respects a paused seek', async ({ page, origin }) => {
	const finish = await openDuringVerification(page, origin);
	await pagePlay(page).click();
	await expect.poll(() => time(page)).toBeGreaterThan(0.25);
	expect.soft(await time(page)).toBeGreaterThanOrEqual(90);
	await page.getByTestId('player-bar').getByRole('button', { name: 'Pause', exact: true }).click();
	await page.getByTestId('player-seek').press('Home');
	await page.getByTestId('player-seek').press('PageUp');
	await expect.poll(() => time(page)).toBeCloseTo(12, 0);
	await finish();
	expect(await time(page)).toBeCloseTo(12, 0);
});

test('page Play retries a temporary session failure at the shared time', async ({ page, origin }) => {
	const finish = await openDuringVerification(page, origin);
	await finish(503);
	await pagePlay(page).click();
	await expect(page.getByTestId('audio-player')).toHaveCount(1);
	await expect.poll(() => time(page)).toBeGreaterThanOrEqual(90);
});

async function openWithQueue(page: Page, origin: string, first: typeof listedSong) {
	await signIn(page, origin, [first, newest[1]!, newest[2]!]);
	await page.goto(`${origin}/library/tracks`);
	for (const title of [first.title, 'New Song 2']) {
		await library.queueSong(page.getByTestId('library-item').filter({ hasText: title }));
	}
	await expect(page.getByTestId('queue-item')).toContainText([first.title, 'New Song 2']);
	await page.goto(`${origin}/s/track/${mbid}?t=90`);
	await expect(page.getByTestId('library-now-playing')).toContainText(song.title);
}

test('Library keeps queue edits after opening an unlisted timed song', async ({ page, origin }) => {
	await openWithQueue(page, origin, newest[0]!);
	await library.visitNewSongs(page);
	await library.queueSong(page.getByTestId('library-item').filter({ hasText: 'New Song 1' }));
	const queue = page.getByTestId('queue-item');
	await expect(queue.last()).toContainText('New Song 1');
	await page.reload();
	await expect(page.getByTestId('library-now-playing')).toContainText('New Song 0');
	await library.openQueue(page);
	await expect(queue).toHaveCount(3);
	await expect(queue).toContainText(['New Song 0', 'New Song 2', 'New Song 1']);
});

test('reloading a timed song keeps the selection made with Next', async ({ page, origin }) => {
	await openWithQueue(page, origin, listedSong);
	await library.nextButton(page).click();
	const current = page.getByTestId('library-now-playing');
	await expect(current).toContainText('New Song 2');
	await page.reload();
	await expect(current).toContainText('New Song 2');
});
