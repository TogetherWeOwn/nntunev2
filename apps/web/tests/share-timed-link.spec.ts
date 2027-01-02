import { expect, type Page, type Request, type Route } from '@playwright/test';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import * as library from './helpers/library-page.js';
import { routeOnce } from './helpers/route-once.js';
import { serveRangedAudio, test } from './helpers/private-music-fixture.js';

const SECONDS = 120;
const mbid = '40000000-0000-4000-8000-000000000001';
const song = {
	mbid, track_id: '50000000-0000-4000-8000-000000000001', title: 'Harbor Song', artist: 'Rope Walk', artist_mbid: null,
	release_mbid: null, release: null, year: 2019, duration_ms: SECONDS * 1000, art_url: null, available: true
};
const radioSong = { ...song, mbid: '40000000-0000-4000-8000-000000000002', track_id: '50000000-0000-4000-8000-000000000002', title: 'Radio Song' };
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
const nowPlaying = (page: Page) => page.getByTestId('library-now-playing');
const pagePlay = (page: Page) => page.getByRole('button', { name: 'Play Harbor Song', exact: true });

async function signIn(page: Page, origin: string, listed = newest) {
	const audio = silentWav();
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => listed, playableTrackId: (id) => (id === song.track_id || id === radioSong.track_id ? id : undefined),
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
		await expect(page.getByTestId('library-now-playing')).toContainText(song.title);
		await library.openQueue(page);
		const position = page.getByTestId('queue-position');
		if (listed) {
			await expect(position).toContainText('Track 1 of 3');
			await expect(queue).toContainText(order);
		} else {
			await expect(position).toContainText('Track 4 of 4');
			await leave.Previous(page);
			await expect(position).toContainText('Track 3 of 4');
			await expect(queue).toContainText(['New Song 1', song.title]);
		}
	});
}

const openLink = (page: Page, origin: string) => page.goto(`${origin}/s/track/${mbid}?t=90`);

async function openDuringVerification(page: Page, origin: string, visit: () => Promise<unknown> = () => openLink(page, origin)) {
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
	await visit();
	const check = await held.promise;
	return async (status = 200) => {
		if (status === 503) await check.fulfill({ status, json: { code: 'unavailable', message: 'busy', retryable: true } });
		else await check.fallback();
		await settled.promise;
		await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
	};
}

test('leaving during verification keeps the abandoned song out of the player', async ({ page, origin }) => {
	await signIn(page, origin);
	const finish = await openDuringVerification(page, origin);
	await page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true }).click();
	await page.waitForURL('**/home');
	await finish();
	await expect(page.getByTestId('library-now-playing')).toHaveCount(0);
});

test('early page Play uses the shared time and late verification respects a paused seek', async ({ page, origin }) => {
	await signIn(page, origin);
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
	await signIn(page, origin);
	const finish = await openDuringVerification(page, origin);
	await finish(503);
	await pagePlay(page).click();
	await expect(page.getByTestId('audio-player')).toHaveCount(1);
	await expect.poll(() => time(page)).toBeGreaterThanOrEqual(90);
});

async function saveQueue(page: Page, origin: string, first: typeof listedSong) {
	await signIn(page, origin, [first, newest[1]!, newest[2]!]);
	await page.goto(`${origin}/library/tracks`);
	for (const title of [first.title, 'New Song 2']) {
		await library.queueSong(page.getByTestId('library-item').filter({ hasText: title }));
	}
	await expect(page.getByTestId('queue-item')).toContainText([first.title, 'New Song 2']);
}

async function openWithQueue(page: Page, origin: string, first: typeof listedSong) {
	await saveQueue(page, origin, first);
	await openLink(page, origin);
	await expect(nowPlaying(page)).toContainText(song.title);
}

/** Adds one more song in Library and checks that reload preserves the order and selection. */
async function expectSavedQueue(page: Page, selected = song.title, added = [song.title]) {
	await library.visitNewSongs(page);
	await library.queueSong(page.getByTestId('library-item').filter({ hasText: 'New Song 1' }));
	const queue = page.getByTestId('queue-item');
	await expect(queue.last()).toContainText('New Song 1');
	await page.reload();
	await expect(nowPlaying(page)).toContainText(selected);
	await library.openQueue(page);
	const order = ['New Song 0', 'New Song 2', ...added, 'New Song 1'];
	const current = order.indexOf(selected);
	await expect(page.getByTestId('queue-position')).toContainText(`Track ${current + 1} of ${order.length}`);
	await expect(queue).toContainText(order.slice(current));
	await page.getByRole('button', { name: 'Recently played', exact: true }).click();
	const played = page.getByRole('list', { name: 'Recently played', exact: true }).locator('strong');
	await expect(played).toHaveText(order.slice(0, current).reverse());
}

test('Library keeps queue edits after opening an unlisted timed song', async ({ page, origin }) => {
	await openWithQueue(page, origin, newest[0]!);
	await expectSavedQueue(page);
});

for (const status of [200, 503]) {
	test(`Add to queue ${status === 503 ? 'after a failed' : 'during a slow'} session check keeps the saved queue`, async ({ page, origin }) => {
		await saveQueue(page, origin, newest[0]!);
		const finish = await openDuringVerification(page, origin);
		if (status === 503) await finish(status);
		await library.pageAction(page, 'Add to queue');
		await expect(nowPlaying(page)).toContainText(song.title);
		if (status !== 503) await finish();
		await library.openQueue(page);
		await expect(page.getByTestId('queue-position')).toContainText('Track 3 of 3');
		await page.getByTestId('player-bar').getByRole('button', { name: 'Play', exact: true }).click();
		await expect.poll(() => time(page)).toBeGreaterThanOrEqual(90);
		await expectSavedQueue(page);
	});
}

test('reloading an unlisted timed song opens it again while it is selected', async ({ page, origin }) => {
	await openWithQueue(page, origin, newest[0]!);
	await page.reload();
	await expect(nowPlaying(page)).toContainText(song.title);
	await pagePlay(page).click();
	await expect.poll(() => time(page)).toBeGreaterThanOrEqual(90);
});

const leave = {
	Next: (page: Page) => library.nextButton(page).click(),
	Previous: (page: Page) => page.getByRole('button', { name: 'Previous track', exact: true }).click(),
	async Remove(page: Page) {
		await library.openQueue(page);
		await library.queueClick(page.getByRole('button', { name: 'Remove Harbor Song from queue', exact: true }));
	}
};
for (const [way, first] of [['Next', listedSong], ['Previous', newest[0]!], ['Remove', listedSong], ['Remove', newest[0]!]] as const) {
	test(`reloading a timed song keeps the selection made with ${way}, ${first === listedSong ? 'in' : 'outside'} the Library`, async ({ page, origin }) => {
		await openWithQueue(page, origin, first);
		await leave[way](page);
		await expect(nowPlaying(page)).toContainText('New Song 2');
		await page.reload();
		await expect(nowPlaying(page)).toContainText('New Song 2');
	});
}

/** Puts the first song in the saved queue once more, at the end. */
const repeatFirst = (page: Page, changes = {}) => page.evaluate((changes) => {
	const key = Object.keys(sessionStorage).find((key) => key.startsWith('nntune.library.queue.v1.'))!;
	const saved = JSON.parse(sessionStorage.getItem(key)!);
	sessionStorage.setItem(key, JSON.stringify({ ...saved, orderIds: [...saved.orderIds, saved.orderIds[0]], ...changes }));
}, changes);

test('reloading a timed song keeps the later copy of it that is selected', async ({ page, origin }) => {
	await saveQueue(page, origin, listedSong);
	await repeatFirst(page);
	await openLink(page, origin);
	await library.openQueue(page);
	const position = page.getByTestId('queue-position');
	await expect(position).toContainText('Track 1 of 3');
	await leave.Next(page);
	await leave.Next(page);
	await expect(position).toContainText('Track 3 of 3');
	await page.reload();
	await library.openQueue(page);
	await expect(position).toContainText('Track 3 of 3');
});

test('a timed song opens at its upcoming copy', async ({ page, origin }) => {
	await saveQueue(page, origin, listedSong);
	await repeatFirst(page, { currentId: newest[2]!.id, currentIndex: 1 });
	await openLink(page, origin);
	await library.openQueue(page);
	await expect(page.getByTestId('queue-position')).toContainText('Track 3 of 3');
});

test('a timed song outside the Library keeps the selected copy of a repeated song', async ({ page, origin }) => {
	await saveQueue(page, origin, newest[0]!);
	await repeatFirst(page, { currentIndex: 2 });
	await openLink(page, origin);
	await library.openQueue(page);
	const position = page.getByTestId('queue-position');
	await expect(position).toContainText('Track 4 of 4');
	await page.goto(`${origin}/library/tracks`);
	await library.openQueue(page);
	await expect(position).toContainText('Track 4 of 4');
	await expect(nowPlaying(page)).toContainText(song.title);
	await leave.Previous(page);
	await expect(position).toContainText('Track 3 of 4');
	await page.reload();
	await library.openQueue(page);
	await expect(position).toContainText('Track 3 of 4');
});

test('Play next during a slow session check puts the song of a used link next', async ({ page, origin }) => {
	await openWithQueue(page, origin, newest[0]!);
	await leave.Previous(page);
	await leave.Previous(page);
	await expect(nowPlaying(page)).toContainText('New Song 0');
	const release = await stopChecks(page, origin, 0);
	await page.reload();
	await page.getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Play next', exact: true }).click();
	release();
	await library.openQueue(page);
	await expect(page.getByTestId('queue-position')).toContainText('Track 1 of 3');
	await leave.Next(page);
	await expect(nowPlaying(page)).toContainText(song.title);
});

test('reloading a used link keeps what was selected after a reload in Library', async ({ page, origin }) => {
	await openWithQueue(page, origin, listedSong);
	await library.visitNewSongs(page);
	await page.waitForURL('**/library/tracks');
	await page.reload();
	await expect(nowPlaying(page)).toContainText(song.title);
	await leave.Next(page);
	await expect(nowPlaying(page)).toContainText('New Song 2');
	await page.goBack();
	await expect(pagePlay(page)).toBeVisible();
	await page.reload();
	await expect(nowPlaying(page)).toContainText('New Song 2');
});

test('going Back to a used link lets a radio that still loads start', async ({ page, origin }) => {
	await signIn(page, origin);
	await openLink(page, origin);
	await expect(nowPlaying(page)).toContainText(song.title);
	const radio = Promise.withResolvers<Route>();
	await page.route(`${origin}/v1/radio?**`, (route) => radio.resolve(route));
	await library.pageAction(page, 'Go to song radio');
	const held = await radio.promise;
	await page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true }).click();
	await page.waitForURL('**/home');
	await page.goBack();
	await expect(pagePlay(page)).toBeVisible();
	await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
	await held.fulfill({ json: { items: [radioSong] } });
	await expect(nowPlaying(page)).toContainText('Radio Song');
});

test('a song removed after its timed link opened in a new tab stays away on reload, and Play plays it', async ({ page, origin }) => {
	await signIn(page, origin);
	await openLink(page, origin);
	await expect(nowPlaying(page)).toContainText(song.title);
	await page.reload();
	await expect(nowPlaying(page)).toContainText(song.title);
	await leave.Remove(page);
	await expect(nowPlaying(page)).toHaveCount(0);
	const checked = page.waitForResponse(`${origin}/v1/me/likes/session`);
	await page.reload();
	await (await checked).finished();
	await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
	await expect(nowPlaying(page)).toHaveCount(0);
	await pagePlay(page).click();
	await expect.poll(() => time(page)).toBeGreaterThan(0.25);
	expect(await time(page)).toBeLessThan(30);
});

const goHome = async (page: Page) => {
	await page.getByTestId('shell-topbar').getByRole('link', { name: 'Home', exact: true }).click();
	await page.waitForURL('**/home');
};

/** Answers every session check of the song page with 503, or with nothing for a `status` of 0, until the returned function runs. */
async function stopChecks(page: Page, origin: string, status: number) {
	const gate = Promise.withResolvers<void>();
	let stopped = true;
	await page.route(`${origin}/v1/me/likes/session`, async (check) => {
		if (!stopped || !page.url().startsWith(`${origin}/track/`)) return check.fallback();
		if (status) return check.fulfill({ status, json: { code: 'unavailable', message: 'busy', retryable: true } });
		await gate.promise;
		await check.fallback();
	});
	return () => { stopped = false; gate.resolve(); };
}

test('Add to queue keeps the saved queue when the listener leaves during a slow session check', async ({ page, origin }) => {
	await saveQueue(page, origin, newest[0]!);
	const release = await stopChecks(page, origin, 0);
	await openLink(page, origin);
	await library.pageAction(page, 'Add to queue');
	await goHome(page);
	release();
	await expect(nowPlaying(page)).toContainText('New Song 0');
	await library.openQueue(page);
	await expect(page.getByTestId('queue-item')).toContainText(['New Song 0', 'New Song 2', song.title]);
	await expectSavedQueue(page, 'New Song 0');
});

test('Add to queue says so and keeps the saved queue while the session check keeps failing', async ({ page, origin }) => {
	await saveQueue(page, origin, newest[0]!);
	const release = await stopChecks(page, origin, 503);
	await openLink(page, origin);
	await library.pageAction(page, 'Add to queue');
	await expect(page.getByText('We couldn’t do that. Try again.')).toBeVisible();
	await expect(nowPlaying(page)).toHaveCount(0);
	release();
	await expectSavedQueue(page, 'New Song 0', []);
});

test('song radio after a failed session check keeps the saved queue', async ({ page, origin }) => {
	await saveQueue(page, origin, newest[0]!);
	await page.route(`${origin}/v1/radio?**`, (route) => route.fulfill({ json: { items: [radioSong] } }));
	const finish = await openDuringVerification(page, origin);
	await finish(503);
	await library.pageAction(page, 'Go to song radio');
	await expect(nowPlaying(page)).toContainText('Radio Song');
	await expectSavedQueue(page, 'Radio Song', [song.title, 'Radio Song']);
});

for (const last of ['Play', 'song radio']) {
	test(`of Play and song radio during a slow session check the last press wins, here ${last}`, async ({ page, origin }) => {
		await signIn(page, origin);
		let asked = 0;
		await page.route(`${origin}/v1/radio?**`, (route) => { asked++; return route.fulfill({ json: { items: [radioSong] } }); });
		const release = await stopChecks(page, origin, 0);
		await openLink(page, origin);
		if (last !== 'Play') await pagePlay(page).click();
		await library.pageAction(page, 'Go to song radio');
		if (last === 'Play') await pagePlay(page).click();
		release();
		await expect(nowPlaying(page)).toContainText(last === 'Play' ? song.title : 'Radio Song');
		await expect.poll(() => time(page)).toBeGreaterThan(last === 'Play' ? 90 : 0.25);
		await page.waitForLoadState('networkidle');
		await expect(nowPlaying(page)).toContainText(last === 'Play' ? song.title : 'Radio Song');
		expect(asked).toBe(last === 'Play' ? 0 : 1);
	});
}

test('Play still plays from the shared time when the listener leaves during a slow session check', async ({ page, origin }) => {
	await signIn(page, origin);
	const release = await stopChecks(page, origin, 0);
	await openLink(page, origin);
	await pagePlay(page).click();
	await goHome(page);
	release();
	await expect(nowPlaying(page)).toContainText(song.title);
	await expect.poll(() => time(page)).toBeGreaterThanOrEqual(90);
});

test('a link that the listener left before it opened does not take over on Back', async ({ page, origin }) => {
	await signIn(page, origin);
	const likes = Promise.withResolvers<void>();
	await page.route(`${origin}/v1/me/likes`, async (route) => {
		await likes.promise;
		await route.fulfill({ status: 404 });
	});
	const finish = await openDuringVerification(page, origin);
	await expect(pagePlay(page)).toBeVisible();
	await library.visitNewSongs(page);
	await page.waitForURL('**/library/tracks');
	await finish();
	const row = page.getByTestId('library-item').filter({ hasText: 'New Song 7' });
	const more = row.getByTestId('track-more');
	await more.click();
	const menu = page.getByRole('menu', { name: 'Actions for New Song 7' });
	const add = menu.getByRole('menuitem', { name: 'Add to queue', exact: true });
	await expect(add).toBeVisible();
	const pane = page.getByRole('main');
	const initialScroll = await pane.evaluate((main) => main.scrollTop);
	// The late notice above the rows makes Chromium adjust the Library pane's scroll position.
	likes.resolve();
	await expect(page.getByText('Account likes are unavailable. Refresh the library to try again.')).toBeVisible();
	await expect.poll(() => pane.evaluate((main) => main.scrollTop)).not.toBe(initialScroll);
	await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
	await expect(add).toBeVisible();
	await pane.evaluate((main, offset) => { main.scrollTop = offset; }, initialScroll);
	await expect(menu).toHaveCount(0);
	await more.click();
	await add.click();
	await library.openQueue(page);
	await expect(nowPlaying(page)).toContainText('New Song 7');
	while (!page.url().includes('/track/')) await page.goBack();
	await expect(pagePlay(page)).toBeVisible();
	await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
	await expect(nowPlaying(page)).toContainText('New Song 7');
});

for (const [way, status] of [['Back', 200], ['a reload', 503]] as const) {
	test(`a link that did not open yet opens after ${way}`, async ({ page, origin }) => {
		await signIn(page, origin);
		const finish = await openDuringVerification(page, origin);
		await expect(pagePlay(page)).toBeVisible();
		if (way === 'Back') await goHome(page);
		await finish(status);
		await expect(nowPlaying(page)).toHaveCount(0);
		await (way === 'Back' ? page.goBack() : page.reload());
		await expect(nowPlaying(page)).toContainText(song.title);
		await pagePlay(page).click();
		await expect.poll(() => time(page)).toBeGreaterThanOrEqual(90);
	});
}

for (const status of [200, 503]) {
	test(`one press on Play plays the song of a used link ${status === 503 ? 'after a failed' : 'during a slow'} session check`, async ({ page, origin }) => {
		await openWithQueue(page, origin, listedSong);
		await leave.Next(page);
		await expect(nowPlaying(page)).toContainText('New Song 2');
		const finish = await openDuringVerification(page, origin, () => page.reload());
		if (status === 503) await finish(status);
		await pagePlay(page).click();
		await expect(nowPlaying(page)).toContainText(song.title);
		await expect.poll(() => time(page)).toBeGreaterThan(0.25);
		if (status !== 503) await finish();
		await expect(nowPlaying(page)).toContainText(song.title);
		expect(await time(page)).toBeLessThan(30);
	});
}

const album = { mbid: '70000000-0000-4000-8000-000000000001', title: 'Harbor Album', type: 'Album', artist: song.artist, artist_mbid: null, year: 2019, release_mbid: null, art_url: null };
const playlist = { id: 'harbor', name: 'Harbor Playlist', description: '', is_public: false, folder_id: null, cover_url: null, track_count: 1, updated_at: 1_700_000_000 };

for (const [path, title] of [
	[`/track/${mbid}`, song.title],
	[`/album/${album.mbid}`, album.title],
	[`/playlist/${playlist.id}`, playlist.name]
] as const) {
	for (const recovers of [true, false]) {
		test(`main Play on ${path} ${recovers ? 'retries playback' : 'explains a persistent session failure'}`, async ({ page, origin }) => {
			await signIn(page, origin, []);
			await page.route(`${origin}/v1/release-groups/${album.mbid}*`, (route) => route.fulfill({ json: { album, tracks: [song], versions: [] } }));
			await page.route(`${origin}/v1/me/playlists`, (route) => route.fulfill({ json: { folders: [], playlists: [playlist] } }));
			await page.route(`${origin}/v1/me/playlists/${playlist.id}?positions=0`, (route) => route.fulfill({ json: { ...playlist, track_mbids: [mbid] } }));
			const session = `${origin}/v1/me/likes/session`;
			let unavailable = false;
			await page.route(session, (route) => unavailable ? route.fulfill({ status: 503 }) : route.fallback());
			await page.goto(origin + path);
			const play = page.getByRole('main').getByRole('button', { name: `Play ${title}`, exact: true }).first();
			await expect(play).toBeVisible();
			await page.getByTestId('track-more').click();
			unavailable = true;
			await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
			await expect(page.getByRole('main').locator('li[aria-current="true"]')).toContainText(song.title);
			unavailable = !recovers;
			await play.click();
			if (!recovers) {
				await expect(page.getByText('We couldn’t verify your playback session. Try Play again.')).toBeVisible();
				return;
			}
			await expect(page.getByTestId('audio-player')).toHaveJSProperty('paused', false);
			await expect.poll(() => time(page)).toBeGreaterThan(0);
		});
	}
}

const daylistTitle = 'Harbor morning';
const sessionFailure = 'We couldn’t verify your playback session. Try Play again.';

async function queuePageSong(page: Page, title: string) {
	await page.getByRole('main').getByRole('button', { name: `More options for ${title}`, exact: true }).click();
	await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
}

async function queueWithoutSession(page: Page, origin: string, collection: 'daylist' | 'album') {
	await signIn(page, origin, []);
	await page.route(`${origin}/v1/me/daylist*`, (route) => route.fulfill({
		json: { slot: '2026-01-01-morning', part: 'morning', title: daylistTitle, subtitle: '', tracks: [song, radioSong], reason: null }
	}));
	await page.route(`${origin}/v1/release-groups/${album.mbid}*`, (route) => route.fulfill({ json: { album, tracks: [song, radioSong], versions: [] } }));
	const check = `${origin}/v1/me/likes/session`;
	const fail = (route: Route) => route.fulfill({ status: 503 });
	await page.route(check, fail);
	await page.goto(origin + (collection === 'daylist' ? '/daylist' : `/album/${album.mbid}`));
	const failed = page.waitForResponse((response) => response.url() === check && response.status() === 503);
	await queuePageSong(page, song.title);
	await failed;
	await expect(page.getByTestId('mini-player')).toContainText(song.title);
	return () => page.unroute(check, fail);
}

for (const recovers of [true, false]) {
	test(`Play on Daylist ${recovers ? 'recovers from a failed session read' : 'explains a persistent session failure'}`, async ({ page, origin }) => {
		const recover = await queueWithoutSession(page, origin, 'daylist');
		if (recovers) await recover();
		await page.getByRole('main').getByRole('button', { name: `Play ${daylistTitle}`, exact: true }).click();
		if (recovers) await expect.poll(() => time(page)).toBeGreaterThan(0);
		else {
			await expect(page.getByText(sessionFailure)).toBeVisible();
			await expect(page.getByTestId('audio-player')).toHaveCount(0);
		}
	});
}

test('the player bar exposes Play only after the queued song has a verified session', async ({ page, origin }) => {
	const recover = await queueWithoutSession(page, origin, 'daylist');
	const play = page.getByTestId('player-bar').getByRole('button', { name: 'Play', exact: true });
	await expect(play).toHaveCount(0);
	await recover();
	await queuePageSong(page, radioSong.title);
	await play.click();
	await expect.poll(() => time(page)).toBeGreaterThan(0);
	await expect(nowPlaying(page)).toContainText(song.title);
});

test('Play during an Add to queue session retry starts the current song and keeps the addition once', async ({ page, origin }) => {
	const recover = await queueWithoutSession(page, origin, 'album');
	await recover();
	const checkUrl = `${origin}/v1/me/likes/session`;
	const add = Promise.withResolvers<Route>(), play = Promise.withResolvers<Route>();
	await routeOnce(page, checkUrl, (route) => { add.resolve(route); });
	await queuePageSong(page, radioSong.title);
	const addCheck = await add.promise;
	await routeOnce(page, checkUrl, (route) => { play.resolve(route); });
	await page.getByRole('main').getByRole('button', { name: `Play ${album.title}`, exact: true }).click();
	const playCheck = await play.promise;
	await addCheck.fallback();
	await library.openQueue(page);
	const rows = page.getByTestId('queue-item');
	await expect(rows).toContainText([song.title, radioSong.title]);
	await playCheck.fallback();
	await expect.poll(() => time(page)).toBeGreaterThan(0);
	await expect(nowPlaying(page)).toContainText(song.title);
	await expect(rows).toHaveCount(2);
	await expect(rows).toContainText([song.title, radioSong.title]);
});

test('Add to queue during a Play session retry keeps the original song playing', async ({ page, origin }) => {
	const recover = await queueWithoutSession(page, origin, 'album');
	await recover();
	const held = Promise.withResolvers<Route>();
	const checkUrl = `${origin}/v1/me/likes/session`;
	await routeOnce(page, checkUrl, (route) => { held.resolve(route); });
	await Promise.all([
		page.waitForRequest(checkUrl, { timeout: 5000 }),
		page.getByRole('main').getByRole('button', { name: `Play ${album.title}`, exact: true }).click()
	]);
	const check = await held.promise;
	await queuePageSong(page, radioSong.title);
	await library.openQueue(page);
	await expect(page.getByTestId('queue-item')).toContainText([song.title, radioSong.title]);
	await check.fallback();
	await expect.poll(() => time(page)).toBeGreaterThan(0);
	await expect(nowPlaying(page)).toContainText(song.title);
});

for (const [path, title] of [['/library/liked', 'Liked Songs'], ['/library/tracks', 'New on NNTune']]) {
	test(`${title} only exposes queue actions after library session verification`, async ({ page, origin }) => {
		await signIn(page, origin, [{ ...listedSong, like_target_id: mbid }]);
		await page.route(`${origin}/v1/me/likes`, (route) => route.fulfill({
			json: { session_binding: 'A'.repeat(43), items: [{ kind: 'track', target_id: mbid, created_at: 1700000000 }] }
		}));
		const check = `${origin}/v1/me/likes/session`;
		const fail = (route: Route) => route.fulfill({ status: 503 });
		await page.route(check, fail);
		await page.goto(origin + path);
		const main = page.getByRole('main');
		const play = main.getByRole('button', { name: `Play ${title}`, exact: true });
		const retry = main.getByRole('button', { name: /^(Retry|Try again)$/ });
		await expect(retry).toBeVisible();
		await expect(play).toHaveCount(0);
		await expect(main.getByTestId('track-more')).toHaveCount(0);
		await page.unroute(check, fail);
		await retry.click();
		await expect(play).toBeVisible();
		await main.getByTestId('track-more').click();
		await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
		await expect(nowPlaying(page)).toContainText(song.title);
		await play.click();
		await expect.poll(() => time(page)).toBeGreaterThan(0);
	});
}
