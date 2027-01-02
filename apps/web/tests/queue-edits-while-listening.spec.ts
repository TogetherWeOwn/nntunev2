import { expect, type BrowserContext, type Page } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { nextButton, openQueue, queueClick } from './helpers/library-page.js';
import { pinEndOfTrackAdvance, serveRangedAudio, test } from './helpers/private-music-fixture.js';

const { player } = PRIVATE_MUSIC;
const album = 'cccccccc-0000-4000-8000-000000000001';
const SECONDS = 30;
const id = (n: number) => `dddddddd-0001-4000-8000-00000000000${n}`;
const songs = [1, 2, 3, 4, 5].map((n) => ({
	mbid: id(n), track_id: id(n), title: `Song ${n}`, artist: 'Band', artist_mbid: null, release_mbid: null, release: null,
	year: 2025, duration_ms: SECONDS * 1000, art_url: null, available: true
}));
const numbers = (ids: (string | null)[]) => ids.map((value) => Number(value?.at(-1)));

/** Silence: 8-bit mono PCM at 8 kHz, whose midpoint is 0x80. */
function silence() {
	const size = 8_000 * SECONDS, header = Buffer.alloc(44);
	header.write('RIFF', 0);
	header.writeUInt32LE(36 + size, 4);
	header.write('WAVEfmt ', 8);
	header.writeUInt32LE(16, 16);
	header.writeUInt16LE(1, 20);
	header.writeUInt16LE(1, 22);
	header.writeUInt32LE(8_000, 24);
	header.writeUInt32LE(8_000, 28);
	header.writeUInt16LE(1, 32);
	header.writeUInt16LE(8, 34);
	header.write('data', 36);
	header.writeUInt32LE(size, 40);
	return Buffer.concat([header, Buffer.alloc(size, 0x80)]);
}

async function serve(context: BrowserContext, origin: string) {
	const audio = silence(), asked: number[] = [], gone = new Set<number>();
	let failNext: 'refuse' | 'lose' | undefined;
	let newest: string | undefined;
	let held: PromiseWithResolvers<void> | undefined;
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.route((url) => url.origin === origin && url.pathname.startsWith('/v1/'), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url());
		if (pathname === '/v1/auth/magic/finish') {
			return route.fulfill({ headers: { 'set-cookie': 'sid=A; Path=/; HttpOnly; SameSite=Lax' }, json: { ok: true, email: 'a@example.test' } });
		}
		if (!/(?:^|; )sid=A/.test(await request.headerValue('cookie') ?? '')) {
			return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'x', retryable: false } });
		}
		if (pathname.startsWith('/v1/plays/media/')) return serveRangedAudio(route, audio, 'audio/wav');
		if (pathname === '/v1/me/likes/session') return route.fulfill({ json: { session_binding: 'A'.repeat(43), items: [] } });
		if (pathname === '/v1/me/hidden') return route.fulfill({ json: { tracks: [], artists: [] } });
		if (pathname === `/v1/release-groups/${album}`) {
			return route.fulfill({ json: { album: { mbid: album, title: 'Album', type: 'Album', year: 2025, artist: 'Band', artist_mbid: null, release_mbid: null, art_url: null }, tracks: songs, versions: [] } });
		}
		if (pathname === player.plays) {
			const { track_id: trackId, session_id: playbackSessionId, play_id: resumed, check } = request.postDataJSON();
			if (check) return route.fulfill({ json: { turnstile: null, playing: false } });
			const playId = resumed ?? `play_${asked.push(...numbers([trackId]))}`;
			const mode = resumed ? undefined : failNext;
			if (!resumed) failNext = undefined;
			if (mode === 'refuse') return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'x', retryable: true } });
			const refused = resumed ? undefined : gone.has(numbers([trackId])[0]!);
			await held?.promise;
			// A start replaces the member's earlier play, which can't go on after that.
			if (refused ?? resumed !== newest) {
				return route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } });
			}
			newest = playId;
			if (mode === 'lose') return route.abort('failed');
			return route.fulfill({ json: { sessionBinding: 'A'.repeat(43), playbackSessionId, trackId, playId, durationMs: SECONDS * 1000 } });
		}
		return route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } });
	});
	return {
		asked, gone,
		refuseNext() { failNext = 'refuse'; },
		loseNext() { failNext = 'lose'; },
		/** The next starts wait for their answer until the returned function runs. */
		hold() {
			const mine = held = Promise.withResolvers<void>();
			return () => { held = undefined; mine.resolve(); };
		}
	};
}

test.use({ viewport: { width: 1440, height: 900 } });

/** Plays Song 1 with Songs 2 and 3 behind it, from the album page. */
async function listen(context: BrowserContext, page: Page, origin: string) {
	const { asked, gone, hold, refuseNext, loseNext } = await serve(context, origin);
	await page.addInitScript(() => {
		const heard = new Set<HTMLMediaElement>();
		Object.assign(globalThis, { heard });
		const { play } = HTMLMediaElement.prototype;
		HTMLMediaElement.prototype.play = function () { heard.add(this); return play.call(this); };
	});
	await page.goto(`${origin}/auth/magic?token=A`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library');
	await page.goto(`${origin}/album/${album}`);

	const row = (n: number) => page.getByTestId(player.queueItem).and(page.locator(`[${player.queueId}="${id(n)}"]`));
	const visible = async () => numbers(await page.getByTestId(player.queueItem).evaluateAll((items, attr) => items.map((item) => item.getAttribute(attr)), player.queueId));
	const active = async () => numbers(await page.locator(player.currentQueueItem).evaluateAll((items, attr) => items.map((item) => item.getAttribute(attr)), player.queueId));
	/** The songs that sound, from the address each audio element plays. */
	const sounding = async () => numbers(await page.evaluate(() => [...(globalThis as unknown as { heard: Set<HTMLMediaElement> }).heard]
		.filter((audio) => !audio.paused && !audio.ended && audio.currentSrc).map((audio) => audio.currentSrc.split('/media/')[1]!.split('/')[0]!)));
	const fromAlbum = async (n: number, action: 'Add to queue' | 'Play next') => {
		await page.getByRole('main').getByRole('button', { name: `More options for Song ${n}`, exact: true }).click();
		await page.getByRole('menuitem', { name: action, exact: true }).click();
	};
	const edits = {
		add: (n: number) => fromAlbum(n, 'Add to queue'),
		playNext: (n: number) => fromAlbum(n, 'Play next'),
		moveUp: (n: number) => queueClick(row(n).getByRole('button', { name: `Move Song ${n} up`, exact: true })),
		remove: (n: number) => queueClick(row(n).getByRole('button', { name: `Remove Song ${n} from queue`, exact: true }))
	};
	/** The first visible song is the active one and the only one that sounds. */
	const follows = async (queue: number[]) => {
		await expect.poll(async () => ({ visible: await visible(), active: await active(), sounding: await sounding() }), { timeout: 12_000 })
			.toEqual({ visible: queue, active: queue.slice(0, 1), sounding: queue.slice(0, 1) });
	};
	const nearEnd = async (seconds = 4) => {
		const audio = page.locator(`audio[data-testid="${player.audio}"]:not([data-retiring])`);
		await expect.poll(() => audio.evaluate((node: HTMLAudioElement) => node.buffered.length > 0 && node.buffered.end(node.buffered.length - 1) >= node.duration - 0.5)).toBe(true);
		await audio.evaluate((node: HTMLAudioElement, left) => { node.currentTime = node.duration - left; }, seconds);
	};

	for (const n of [1, 2, 3]) await edits.add(n);
	await openQueue(page);
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
	await follows([1, 2, 3]);
	return { asked, gone, hold, refuseNext, loseNext, edits, follows, nearEnd, visible, active, sounding };
}

for (const handover of ['before the song ends', 'after the song has ended'] as const) {
	test(`every edit leaves the song playing, and the edited queue then plays in its visible order (next song opened ${handover})`, async ({ context, page, origin }) => {
		test.setTimeout(120_000);
		if (handover === 'after the song has ended') await pinEndOfTrackAdvance(page);
		const { asked, edits, follows, nearEnd, sounding } = await listen(context, page, origin);

		for (const [edit, n, queue] of [
			['moveUp', 3, [1, 3, 2]],
			['add', 4, [1, 3, 2, 4]],
			['playNext', 5, [1, 5, 3, 2, 4]],
			['playNext', 4, [1, 4, 5, 3, 2]],
			['remove', 3, [1, 4, 5, 2]]
		] as const) {
			await edits[edit](n);
			await follows([...queue]);
		}
		expect(asked, 'no edit opens another play').toEqual([1]);

		for (const rest of [[4, 5, 2], [5, 2], [2]]) {
			await nearEnd();
			await follows(rest);
		}
		expect(asked).toEqual([1, 4, 5, 2]);
		await nearEnd();
		await expect.poll(sounding, { timeout: 12_000 }).toEqual([]);
	});
}

const changes = [
	['moving a song up', 'moveUp', 3, [3, 2]],
	['adding a song', 'add', 4, [2, 3, 4]],
	['playing a song next', 'playNext', 4, [4, 2, 3]],
	['removing the next song', 'remove', 2, [3]]
] as const;

// A click can finish before the account check. Keep the start pending until the edit is visible.
for (const [name, edit, n, rest] of changes) {
	test(`${name} while the next song is being opened early plays the queue as it then looks`, async ({ context, page, origin }) => {
		const { asked, hold, edits, visible, follows, nearEnd } = await listen(context, page, origin);
		const release = hold();
		await nearEnd(5);
		await expect.poll(() => asked).toEqual([1, 2]);
		await edits[edit](n);
		await expect.poll(visible).toEqual([1, ...rest]);
		release();
		await follows([...rest]);
	});

	test(`${name} while the next song is being opened after the end plays the queue as it then looks`, async ({ context, page, origin }) => {
		await pinEndOfTrackAdvance(page);
		const { asked, hold, edits, visible, follows, nearEnd, sounding } = await listen(context, page, origin);
		const release = hold();
		await nearEnd(1);
		await expect.poll(() => asked).toEqual([1, 2]);
		await expect.poll(sounding).toEqual([]);
		await edits[edit](n);
		await expect.poll(visible).toEqual([1, ...rest]);
		release();
		await follows([...rest]);
	});

	test(`${name} after the song has ended, with the early opening still unanswered, plays the queue as it then looks`, async ({ context, page, origin }) => {
		const { asked, hold, edits, visible, follows, nearEnd, sounding } = await listen(context, page, origin);
		const release = hold();
		await nearEnd(3);
		await expect.poll(() => asked).toEqual([1, 2]);
		await expect.poll(sounding).toEqual([]);
		await edits[edit](n);
		await expect.poll(visible).toEqual([1, ...rest]);
		release();
		await follows([...rest]);
	});

	test(`${name} just before the song ends, with the early opening still unanswered, plays the queue as it then looks`, async ({ context, page, origin }) => {
		const { asked, hold, edits, visible, follows, nearEnd, sounding } = await listen(context, page, origin);
		const release = hold();
		await nearEnd(5);
		await expect.poll(() => asked).toEqual([1, 2]);
		await edits[edit](n);
		await expect.poll(visible).toEqual([1, ...rest]);
		expect(await sounding(), 'the edit comes before the end').toEqual([1]);
		await expect.poll(sounding, { timeout: 12_000 }).toEqual([]);
		release();
		await follows([...rest]);
	});

	test(`${name} right after Next plays the queue as it then looks`, async ({ context, page, origin }) => {
		const { asked, hold, edits, visible, follows } = await listen(context, page, origin);
		const release = hold();
		await nextButton(page).click();
		await expect.poll(() => asked).toEqual([1, 2]);
		await edits[edit](n);
		await expect.poll(visible).toEqual([1, ...rest]);
		release();
		await follows([...rest]);
	});
}

test('Play next on the song that is already next keeps it coming after the end', async ({ context, page, origin }) => {
	await pinEndOfTrackAdvance(page);
	const { asked, hold, edits, follows, nearEnd, sounding } = await listen(context, page, origin);
	const release = hold();
	await nearEnd(1);
	await expect.poll(() => asked).toEqual([1, 2]);
	await expect.poll(sounding).toEqual([]);
	await edits.playNext(2);
	release();
	await follows([2, 3]);
});

test('Play on a selected song still starts it when the queue is edited before it opens', async ({ context, page, origin }) => {
	const { asked, hold, edits, visible, follows } = await listen(context, page, origin);
	await edits.remove(1);
	const release = hold();
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
	await expect.poll(() => asked).toEqual([1, 2]);
	await edits.add(4);
	await expect.poll(visible).toEqual([2, 3, 4]);
	release();
	await follows([2, 3, 4]);
});

for (const [name, edit, n, refused, queue] of [
	['the same next song', 'add', 4, 2, [1, 2, 3, 4]],
	['another next song', 'moveUp', 3, 3, [1, 3, 2]]
] as const) {
	test(`Play works when an edit just before the end leaves ${name} and it can't be opened`, async ({ context, page, origin }) => {
		const { asked, gone, hold, edits, visible, follows, nearEnd, sounding } = await listen(context, page, origin);
		const release = hold();
		await nearEnd(5);
		await expect.poll(() => asked).toEqual([1, 2]);
		gone.add(refused);
		await edits[edit](n);
		await expect.poll(visible).toEqual([...queue]);
		expect(await sounding(), 'the edit comes before the end').toEqual([1]);
		await expect.poll(sounding, { timeout: 12_000 }).toEqual([]);
		release();
		await expect(page.getByText('Playback stopped. Press Play to continue.').first()).toBeAttached();
		expect(asked).toEqual([1, 2, refused]);
		await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
		await follows([...queue]);
	});
}

test('an edit while the next song is selected and waits for the last one to end does not stop the music', async ({ context, page, origin }) => {
	const { asked, follows, nearEnd } = await listen(context, page, origin);
	await nearEnd(6);
	// This wait takes about two seconds, so the click comes from the page itself.
	const during = await page.evaluate(({ current, attr, next, label }) => new Promise<number>((resolve) => {
		const look = () => {
			if (document.querySelector(current)?.getAttribute(attr) !== next) return void requestAnimationFrame(look);
			document.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!.click();
			resolve([...(globalThis as unknown as { heard: Set<HTMLMediaElement> }).heard].filter((audio) => !audio.paused && !audio.ended).length);
		};
		look();
	}), { current: player.currentQueueItem, attr: player.queueId, next: id(2), label: 'Remove Song 3 from queue' });
	expect(during, 'Song 1 still sounds').toBe(1);
	await follows([2]);
	expect(asked).toEqual([1, 2]);
});

test('a song picked in the queue still starts when the queue is edited before it opens', async ({ context, page, origin }) => {
	const { asked, hold, edits, visible, follows } = await listen(context, page, origin);
	const release = hold();
	await page.getByTestId(player.queueItem).getByRole('button', { name: 'Play Song 3 — Band', exact: true }).click();
	await expect.poll(() => asked).toEqual([1, 3]);
	await edits.add(4);
	await expect.poll(visible).toEqual([1, 2, 3, 4]);
	await edits.remove(2);
	await expect.poll(visible).toEqual([1, 3, 4]);
	release();
	await follows([3, 4]);
});

for (const [name, song, rest] of [['Next track', 3, [3]], ['Previous track', 1, [1, 2, 3]]] as const) {
	test(`${name} pressed while Play still opens the selected song starts the other song`, async ({ context, page, origin }) => {
		const { asked, hold, edits, follows, active, sounding } = await listen(context, page, origin);
		const control = (label: string) => page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: label, exact: true });
		if (song === 3) await edits.remove(1);
		else {
			await control('Pause').click();
			await expect.poll(sounding).toEqual([]);
			await control('Next track').click();
		}
		await expect.poll(active).toEqual([2]);
		expect(await sounding(), 'without Play, the song is only selected').toEqual([]);
		const release = hold();
		await control('Play').click();
		await expect.poll(() => asked).toEqual([1, 2]);
		await control(name).click();
		await expect.poll(active).toEqual([song]);
		release();
		await follows([...rest]);
		expect(asked).toEqual([1, 2, song]);
	});
}

test('Previous still goes back when the queue is edited before that song opens', async ({ context, page, origin }) => {
	const { asked, hold, edits, visible, follows } = await listen(context, page, origin);
	await nextButton(page).click();
	await follows([2, 3]);
	const release = hold();
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Previous track', exact: true }).click();
	await expect.poll(() => asked).toEqual([1, 2, 1]);
	await edits.playNext(4);
	await expect.poll(visible).toEqual([2, 4, 3]);
	release();
	await follows([1, 2, 4, 3]);
});

for (const handover of ['before', 'after'] as const) {
	test(`Play works when an edit brings up a song that can't be opened (next song opened ${handover} the end)`, async ({ context, page, origin }) => {
		if (handover === 'after') await pinEndOfTrackAdvance(page);
		const { asked, gone, hold, edits, visible, follows, nearEnd, sounding } = await listen(context, page, origin);
		gone.add(3);
		const release = hold();
		await nearEnd(handover === 'after' ? 1 : 3);
		await expect.poll(() => asked).toEqual([1, 2]);
		await expect.poll(sounding).toEqual([]);
		await edits.moveUp(3);
		await expect.poll(visible).toEqual([1, 3, 2]);
		release();
		await expect(page.getByText('Playback stopped. Press Play to continue.').first()).toBeAttached();
		expect(asked).toEqual([1, 2, 3]);
		await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
		await follows([1, 3, 2]);
	});
}

test('removing the playing song silences it, and Play starts the song that took its place', async ({ context, page, origin }) => {
	const { edits, follows, visible, active, sounding } = await listen(context, page, origin);
	await edits.remove(1);
	await expect.poll(async () => ({ visible: await visible(), active: await active(), sounding: await sounding() }))
		.toEqual({ visible: [2, 3], active: [2], sounding: [] });
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
	await follows([2, 3]);
});

test('Play replays the ended song after an edit while opening and a refused second start', async ({ context, page, origin }) => {
	await pinEndOfTrackAdvance(page);
	const { asked, hold, refuseNext, edits, visible, follows, nearEnd, sounding } = await listen(context, page, origin);
	const release = hold();
	await nearEnd(1);
	await expect.poll(() => asked).toEqual([1, 2]);
	await expect.poll(sounding).toEqual([]);
	await edits.add(4);
	await expect.poll(visible).toEqual([1, 2, 3, 4]);
	refuseNext();
	release();
	await expect(page.getByText('Playback stopped. Press Play to continue.').first()).toBeAttached();
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
	await follows([1, 2, 3, 4]);
});

test('Play replays the ended song after a lost next-track answer without an edit', async ({ context, page, origin }) => {
	await pinEndOfTrackAdvance(page);
	const { asked, loseNext, follows, nearEnd, sounding } = await listen(context, page, origin);
	loseNext();
	await nearEnd(1);
	await expect.poll(() => asked).toEqual([1, 2]);
	await expect.poll(sounding).toEqual([]);
	await expect(page.getByTestId('queue-announcement')).toHaveText('Could not start the next track. Choose a track to continue.');
	await page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Play', exact: true }).click();
	await follows([1, 2, 3]);
});
