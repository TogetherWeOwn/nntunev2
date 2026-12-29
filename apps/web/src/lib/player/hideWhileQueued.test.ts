import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const observers = vi.hoisted(() => [] as (() => void)[]);
vi.mock('../auth-fence.js', async (original) => ({
	...(await original<typeof import('../auth-fence.js')>()),
	observeAccountSession: (clear: () => void) => {
		observers.push(clear);
		const owner = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async (work: () => unknown) => work() };
		return { prepare() {}, capture: async () => owner, dispose() {} };
	}
}));

import { listener } from '../listener/index.svelte.js';
const resetListener = () => {
	listener.reset();
	return listener.fromSession(listener.fixtureOwner()!.session);
};
import type { CatalogueTrack } from '../catalogue/client.js';
import type { PickedId } from '../catalogue/ids.js';
import { enqueueNext, enqueueTracks, playId, playTracks } from '../catalogue/play.js';
import { albumRows } from '../catalogue/track-rows.js';
import { identifyQueued } from '../library/identify-queued.js';
import { rowsFromLibrary } from '../library/library-rows.js';
import { playRows } from '../library/play-rows.js';
import { hidden, hiddenMenuActions, isQueueTrackBlocked } from '../settings/hidden.svelte.js';
import type { TrackRow } from '../ui/track-table.js';
import { createPlayerController } from './controller.svelte.js';
import { createQueue, currentTrack } from './queue.js';

const id = (kind: number, n: number) => `${kind}0000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const SONG = id(4, 1), GUEST = id(1, 1), BAND = id(1, 2);
/** The album's own rows. The API credits each song itself, and `song` is a guest's. */
const albumSong = (name: string, mbid: string, artist: string, by: string): CatalogueTrack => ({
	mbid, track_id: name, title: name, artist: by, artist_mbid: BAND, artists: [{ mbid: artist, name: by, join_phrase: '' }], artist_credit: by,
	release_mbid: null, release: null, year: null, duration_ms: null, medium_no: null, track_no: null, art_url: null, available: true
});
const songs = [albumSong('song', SONG, GUEST, 'Guest'), albumSong('same', id(4, 2), BAND, 'Band'), albumSong('last', id(4, 3), id(1, 3), 'Other')];
let ALBUM: ReturnType<typeof albumTracks>;
const albumTracks = () => listener.current!.ownAll(songs);
const LIBRARY = { 'nothing': {}, 'no artist': { recording_mbids: [SONG], artist_mbid: null }, "the release's artist": { recording_mbids: [SONG], artist: 'Band', artist_mbid: BAND } };

beforeEach(() => {
	for (const clear of observers) clear();
	vi.stubGlobal('fetch', async (_: string, init?: RequestInit) => Response.json(init?.method ? { hidden: true } : { tracks: [], artists: [] }));
	resetListener();
	ALBUM = albumTracks();
});
afterEach(() => vi.unstubAllGlobals());

/** Nothing here waits on a timer, so a few turns of the event loop finish all the work a reply can start. */
const settle = async () => { for (let turn = 0; turn < 20; turn++) await new Promise((resolve) => setImmediate(resolve)); };

type Known = keyof typeof LIBRARY;
/** The Library page's rows. Of `song`, it knows only what `knows` says. */
const libraryRows = (ids: string[], knows: Known = 'nothing') => rowsFromLibrary(listener.current!.ownAll(ids.map((name) => ({ id: name, ...(name === 'song' && LIBRARY[knows]) }))));

/** Plays the first of `ids`, all queued from the Library. */
async function listen(ids: string[], knows?: Known) {
	await hidden.load();
	const asked: string[] = [], started: string[] = [];
	let gate: { asked: () => void; reply: Promise<boolean> } | undefined;
	const binding = 'A'.repeat(43);
	const owner = listener.current!.session;
	const fetchFn: typeof fetch = async (_, init) => {
		const { session_id, track_id } = JSON.parse(String(init?.body));
		const held = gate;
		gate = undefined;
		asked.push(track_id);
		held?.asked();
		if (await held?.reply === false) return new Response(null, { status: 409 });
		return Response.json({ sessionBinding: binding, playbackSessionId: session_id, trackId: track_id, playId: `play-${asked.length}`, durationMs: 120_000 });
	};
	const source = () => player.streamFor(currentTrack(player.queue.snapshot));
	function mount() {
		const src = source(), playing = currentTrack(player.queue.snapshot)!.id;
		const audio = Object.assign(new EventTarget(), {
			paused: true, ended: false, error: null, isConnected: true, currentTime: 0, duration: 120, getAttribute: () => src, load() {}, remove() {}, removeAttribute() {},
			async play() {
				started.push(playing);
				audio.paused = false;
				for (const type of ['play', 'playing']) audio.dispatchEvent(new Event(type));
			},
			pause() {
				audio.paused = true;
				audio.dispatchEvent(new Event('pause'));
			}
		});
		player.media.attach(audio as unknown as HTMLAudioElement);
	}
	const player = createPlayerController(createQueue([]), { flush: async () => { if (source() && !player.media.audio) mount(); } },
		(audio, src) => audio.getAttribute('src') === src, { fetchFn }, isQueueTrackBlocked);
	onTestFinished(() => player.destroy());
	player.bindBrowserPlayback(owner, binding);
	const rows = libraryRows(ids, knows);
	player.reconcileLibrary(rows, () => true);
	const app = player as unknown as Parameters<typeof playRows>[0];
	const play = (name: string) => playRows(app, rows, name as PickedId);
	await play(ids[0]!);
	return {
		player, app, asked, started, play,
		/** What the row menu of a `TrackTable` does. */
		choose(label: string, name = 'song', shown: readonly TrackRow[] = albumRows(ALBUM)) {
			hiddenMenuActions(shown.find((row) => row.id === name)!).find((action) => action.label === label)!.run();
			identifyQueued(app, shown);
		},
		ids: () => player.queue.snapshot.tracks.map((track) => track.id),
		on: () => [currentTrack(player.queue.snapshot)?.id, player.transportStatus],
		/** Holds the reply to the next play request until `reply()`. */
		hold() {
			const seen = Promise.withResolvers<void>(), reply = Promise.withResolvers<boolean>();
			gate = { asked: seen.resolve, reply: reply.promise };
			return { asked: seen.promise, reply: async (allow = true) => { reply.resolve(allow); await settle(); } };
		},
		async finish() {
			const audio = player.media.audio as unknown as EventTarget & { ended: boolean; paused: boolean; currentTime: number };
			Object.assign(audio, { currentTime: 120, ended: true, paused: true });
			for (const type of ['pause', 'ended']) audio.dispatchEvent(new Event(type));
			await settle();
		}
	};
}

const HIDE_SONG = 'Hide this song', HIDE_ARTIST = 'Don’t play this artist';

describe('a song queued from the Library that the member hides on its album', () => {
	it.each([
		['nothing', HIDE_SONG], ['nothing', HIDE_ARTIST], ['no artist', HIDE_ARTIST], ["the release's artist", HIDE_ARTIST]
	] as const)('is skipped when the Library knows %s and the member picks "%s"', async (knows, label) => {
		const page = await listen(['now', 'song', 'visible'], knows);
		page.choose(label);
		expect(page.on()).toEqual(['now', 'playing']);
		await page.finish();
		expect({ asked: page.asked, started: page.started, on: page.on() }).toEqual({ asked: ['now', 'visible'], started: ['now', 'visible'], on: ['visible', 'playing'] });
		expect(page.ids()).toEqual(['now', 'song', 'visible']);
	});

	it('is skipped when its artist is hidden on another row, after an earlier hide that did not concern it', async () => {
		const page = await listen(['now', 'song', 'visible'], "the release's artist");
		page.choose(HIDE_SONG, 'last');
		page.choose(HIDE_ARTIST);
		await page.finish();
		expect(page.started).toEqual(['now', 'visible']);
	});

	it.each([
		['nothing is hidden', []], ['another song is hidden', [[HIDE_SONG, 'same']]], ['another artist is hidden', [[HIDE_ARTIST, 'last']]],
		['it is shown again', [[HIDE_SONG], ['Show this song'], [HIDE_ARTIST], ['Play this artist again']]]
	] as [string, [string, string?][]][])('still plays when %s', async (_, chosen) => {
		const page = await listen(['now', 'song', 'visible'], 'no artist');
		for (const [label, name] of chosen) page.choose(label, name);
		await page.finish();
		expect({ started: page.started, on: page.on() }).toEqual({ started: ['now', 'song'], on: ['song', 'playing'] });
	});

	it('plays on when it is playing, and still plays when the member picks it', async () => {
		const page = await listen(['song', 'visible']);
		page.choose(HIDE_SONG);
		expect({ started: page.started, on: page.on() }).toEqual({ started: ['song'], on: ['song', 'playing'] });
		await page.play('visible');
		await page.play('song');
		expect({ started: page.started, on: page.on() }).toEqual({ started: ['song', 'visible', 'song'], on: ['song', 'playing'] });
	});
});

it("keeps a guest's song from its album when the Library names the release's artist and the member hides that one there", async () => {
	const page = await listen(['now']);
	await playTracks(page.app, [ALBUM[1]!, ALBUM[0]!, ALBUM[2]!], ALBUM[1], playId(ALBUM[1]!) as PickedId);
	page.choose(HIDE_ARTIST, 'song', libraryRows(['song'], "the release's artist"));
	expect(hidden.artists.map((artist) => artist.id)).toEqual([BAND]);
	await page.finish();
	expect({ started: page.started, on: page.on() }).toEqual({ started: ['now', 'same', 'song'], on: ['song', 'playing'] });
});

describe('a song that waits for permission to play', () => {
	it('skips the hidden song when Play next identifies it while Next is waiting', async () => {
		const page = await listen(['now', 'song', 'visible']);
		const next = page.hold();
		page.player.media.nextFromQueue('system');
		await next.asked;
		await enqueueNext(page.app, [ALBUM[0]!]);
		page.choose(HIDE_SONG);
		await next.reply();

		expect(page.started).toEqual(['now', 'visible']);
		expect(page.asked).toEqual(['now', 'song', 'visible']);
		expect(page.ids()).toEqual(['now', 'song', 'visible']);
		expect(page.on()).toEqual(['visible', 'playing']);
	});

	it.each([
		['Next', 'visible', 'Playing now.', 'Playing visible.'],
		['Next', 'same', 'Playing now.', 'Playing now.'],
		['the end of a song', 'visible', '', 'Playing visible.']
	] as const)('reports no failure when a hidden song is refused after %s, and %s follows', async (from, follower, during, after) => {
		const page = await listen(['now', 'song', follower]);
		const first = page.hold();
		if (from === 'Next') page.player.media.nextFromQueue('button');
		else await page.finish();
		await first.asked;
		page.choose(HIDE_SONG);
		const second = page.hold();
		await first.reply(false);
		await second.asked;
		expect(page.player.queueAnnouncement.text).toBe(during);
		if (follower === 'same') page.choose(HIDE_SONG, 'same');
		await second.reply(follower !== 'same');
		expect(page.player.queueAnnouncement.text).toBe(after);
	});

	it('still reports a refused song that nobody hid', async () => {
		const page = await listen(['now', 'song', 'visible']);
		const next = page.hold();
		page.player.media.nextFromQueue('button');
		await next.asked;
		await next.reply(false);
		expect({ on: page.on(), says: page.player.queueAnnouncement.text }).toEqual({ on: ['now', 'playing'], says: 'Could not start playback.' });
	});

	async function waiting(ids: string[], knows?: Known) {
		const page = await listen(ids, knows), next = page.hold();
		await page.finish();
		await next.asked;
		return { ...page, reply: next.reply };
	}

	it.each([[HIDE_SONG, true], [HIDE_SONG, false], [HIDE_ARTIST, true], [HIDE_ARTIST, false]] as const)('is skipped once the member picks "%s" (permission given: %s)', async (label, allow) => {
		const page = await waiting(['now', 'song', 'visible'], "the release's artist");
		page.choose(label);
		expect(page.started).toEqual(['now']);
		await page.reply(allow);
		expect({ asked: page.asked, started: page.started, on: page.on() }).toEqual({ asked: ['now', 'song', 'visible'], started: ['now', 'visible'], on: ['visible', 'playing'] });
		expect(page.ids()).toEqual(['now', 'song', 'visible']);
	});

	it.each([HIDE_SONG, HIDE_ARTIST])('is skipped when Add to queue shows that the member had hidden it ("%s")', async (label) => {
		const page = await waiting(['now', 'song', 'visible']);
		hiddenMenuActions(albumRows(ALBUM)[0]!).find((action) => action.label === label)!.run();
		await enqueueTracks(page.app, [ALBUM[0]!]);
		await page.reply();
		expect({ started: page.started, on: page.on(), ids: page.ids() }).toEqual({ started: ['now', 'visible'], on: ['visible', 'playing'], ids: ['now', 'song', 'visible'] });
	});

	it('starts once when the hide concerns a later song, which is skipped in its turn', async () => {
		const page = await waiting(['now', 'visible', 'song', 'end'], "the release's artist");
		page.choose(HIDE_ARTIST);
		await page.reply();
		expect({ asked: page.asked, started: page.started, on: page.on() }).toEqual({ asked: ['now', 'visible'], started: ['now', 'visible'], on: ['visible', 'playing'] });
		await page.finish();
		expect({ started: page.started, on: page.on() }).toEqual({ started: ['now', 'visible', 'end'], on: ['end', 'playing'] });
	});

	it('leaves the player stopped, and usable, when it is hidden and nothing follows it', async () => {
		const page = await waiting(['now', 'song']);
		page.choose(HIDE_SONG);
		await page.reply();
		expect({ started: page.started, on: page.on() }).toEqual({ started: ['now'], on: ['now', 'paused'] });
		await page.player.media.playCurrent();
		expect({ started: page.started, on: page.on() }).toEqual({ started: ['now', 'now'], on: ['now', 'playing'] });
	});

	it.each(['hide, then pause', 'pause, then hide'])('stays silent after a pause (%s)', async (order) => {
		const page = await waiting(['now', 'song', 'visible']);
		const steps = [() => page.choose(HIDE_SONG), () => page.player.media.pauseCurrent()];
		for (const step of order.startsWith('hide') ? steps : steps.reverse()) step();
		await page.reply();
		expect({ asked: page.asked, started: page.started, on: page.on()[0] }).toEqual({ asked: ['now', 'song'], started: ['now'], on: 'now' });
	});

	it('gives way to a song the member picks', async () => {
		const page = await waiting(['now', 'song', 'visible', 'end']);
		page.choose(HIDE_SONG);
		const picking = page.play('end');
		await page.reply();
		await picking;
		expect({ started: page.started, on: page.on() }).toEqual({ started: ['now', 'end'], on: ['end', 'playing'] });
	});

	it('counts the finished song once for a sleep timer', async () => {
		const page = await listen(['now', 'song', 'visible', 'end']);
		page.player.media.sleepTimer.start({ kind: 'stop-after-tracks', count: 2 }, 'Sleep after 2 songs');
		const next = page.hold();
		await page.finish();
		await next.asked;
		page.choose(HIDE_SONG);
		await next.reply();
		expect({ started: page.started, on: page.on() }).toEqual({ started: ['now', 'visible'], on: ['visible', 'playing'] });
		expect(page.player.media.sleepTimer.wouldStopAtEnd()).toBe(true);
	});
});
