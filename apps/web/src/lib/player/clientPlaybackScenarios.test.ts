import { createTestListener } from '../listener/testing.js';
import { readFileSync } from 'node:fs';
import { isDeepStrictEqual } from 'node:util';
import { get } from 'svelte/store';
import { afterEach, beforeAll, expect, onTestFinished, test, vi } from 'vitest';
import type { AccountSession } from '../auth-fence.js';
import type { CatalogueTrack } from '../catalogue/client.js';
import { enqueueNext, enqueueTracks, playAll, playId, playTracks, queuedTrack } from '../catalogue/play.js';
import type { PickedId } from '../catalogue/ids.js';
import { claimPlay } from '../latest.js';
import { LIBRARY_AUTH_CONTEXT_KEY } from '../library/cache.js';
import { hidden, isQueueTrackBlocked } from '../settings/hidden.svelte.js';
import type { AppPlayer } from './appPlayerContext.js';
import { handleAppShortcut } from './appShortcuts.js';
import { createPlayerController } from './controller.svelte.js';
import { captureSystemActions } from './fixtures/browserPlayback.js';
import type { PlaybackElement } from './playbackElement.js';
import { createQueue, currentTrack, selectTrack } from './queue.js';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

type State = { queue: string[]; current: string | null; playback: string; position: number | 'end' };
type Expected = State & { upcomingReordered?: true; repeat?: string; opens?: string[]; volume?: number; muted?: boolean; speed?: number };
type Step = { do: string; expect: Expected; release?: string; from?: string; song?: string; songs?: string[]; to?: number; seconds?: number; buffered?: boolean };
type Song = { id: string; recording: string; title: string; artist: string; seconds: number; available: boolean };
type Fixture = {
	library: { songs: Song[]; releases: { id: string; title: string; songs: string[] }[] };
	scenarios: { id: string; area: string; title: string; given: State; steps: Step[] }[];
};

const { library, scenarios }: Fixture = JSON.parse(
	readFileSync(new URL('../../../../../fixtures/client-playback/scenarios.json', import.meta.url), 'utf8'));

const named = <T extends { id: string }>(rows: readonly T[], id: string | null | undefined): T => {
	const row = rows.find((candidate) => candidate.id === id);
	if (!row) throw new Error(`The fixture has no "${id}"`);
	return row;
};
const row = (id: string): CatalogueTrack => {
	const { recording, title, artist, seconds, available } = named(library.songs, id);
	return { mbid: recording, track_id: id, title, artist, artist_mbid: null, release_mbid: null, year: null, duration_ms: seconds * 1000,
		release: library.releases.find(({ songs }) => songs.includes(id))?.title ?? null, medium_no: null, track_no: null, art_url: null, available };
};
const range = (end: number) => ({ length: end > 0 ? 1 : 0, start: () => 0, end: () => end });

/** A media element that keeps time only when a step says so. */
class Deck extends EventTarget {
	paused = true; ended = false; seeking = false; isConnected = true;
	volume = 1; muted = false; playbackRate = 1;
	readonly error = null; readonly readyState = 4; readonly HAVE_METADATA = 1;
	buffered = range(0); readonly played = range(0); readonly seekable: ReturnType<typeof range>;
	#time = 0;
	constructor(readonly song: string, readonly src: string, readonly duration: number) { super(); this.seekable = range(duration); }
	get currentTime() { return this.#time; }
	set currentTime(seconds: number) {
		this.#time = Math.min(this.duration, Math.max(0, seconds));
		this.ended = false;
		this.#later('seeking', 'seeked', 'timeupdate');
	}
	getAttribute() { return this.src; }
	load() {}
	async play() {
		if (this.ended) this.currentTime = 0;
		this.paused = false;
		this.#later('play', 'playing');
	}
	pause() {
		if (this.paused) return;
		this.paused = true;
		this.#later('pause');
	}
	listen(seconds: number) {
		if (this.paused) throw new Error('Nothing is playing');
		this.#time += seconds;
		this.#later('timeupdate');
	}
	finish() {
		this.listen(this.duration - this.#time);
		this.paused = this.ended = true;
		this.#later('pause', 'ended');
	}
	loaded() { this.#later('loadedmetadata', 'canplay'); }
	#later(...types: string[]) { for (const type of types) queueMicrotask(() => this.dispatchEvent(new Event(type))); }
}

const binding = 'A'.repeat(43);

function openClient(systemActions?: ReturnType<typeof captureSystemActions>) {
	const lifetime = new AbortController();
	const account: AccountSession = { generation: 'fixture', signal: lifetime.signal, isCurrent: () => true, run: async (work) => work() };
	const { owner } = createTestListener({ session: account });
	const saved = new Map([[LIBRARY_AUTH_CONTEXT_KEY, 'fixture']]);
	const storage = { getItem: (key: string) => saved.get(key) ?? null, setItem: (key: string, value: string) => void saved.set(key, value),
		removeItem: (key: string) => void saved.delete(key) };
	const decks: Deck[] = [];
	let opens: string[] = [], refused: string[] = [];
	let player: ReturnType<typeof createPlayerController>;
	let mounted: { revision: number; deck: Deck; detach: () => void } | undefined;

	const fetchFn: typeof fetch = async (_path, init) => {
		const { session_id, track_id, play_id } = JSON.parse(String(init?.body));
		if (!play_id) opens.push(track_id);
		if (refused.includes(track_id)) return new Response(null, { status: 409 });
		return Response.json({ sessionBinding: binding, playbackSessionId: session_id, trackId: track_id,
			playId: play_id ?? `play-${decks.length}-${opens.length}`, durationMs: named(library.songs, track_id).seconds * 1000 });
	};

	/** What NativeAudio.svelte does: a new element for each media revision, and none without a source. */
	function render() {
		const track = currentTrack(player.queue.snapshot), src = player.streamFor(track);
		if (mounted && (!src || mounted.revision !== player.mediaRevision)) {
			mounted.deck.isConnected = false;
			mounted.detach();
			mounted = undefined;
		}
		if (mounted || !src || !track) return;
		const deck = new Deck(track.id, src, named(library.songs, track.id).seconds);
		decks.push(deck);
		mounted = { revision: player.mediaRevision, deck, detach: player.media.attach(deck as unknown as PlaybackElement) };
		deck.loaded();
	}

	async function settle() {
		for (let turn = 0; turn < 10; turn++) {
			await new Promise((resolve) => setTimeout(resolve));
			render();
		}
	}

	/** What createLibraryListing does once the library has loaded. */
	function start() {
		player = createPlayerController(createQueue([]), { flush: async () => render() },
			(audio, source) => audio.getAttribute('src') === source, { fetchFn }, isQueueTrackBlocked);
		player.media.speed.restore(null);
		player.bindBrowserPlayback(account, binding);
		const songs = library.songs.map(({ id }) => queuedTrack(row(id)));
		player.reconcileLibrary(songs, () => true);
		const restored = player.queue.restoreLibraryQueue(storage, () => songs);
		if (restored) player.replaceQueue(restored);
	}

	function press(key: string) {
		const event = { key, target: { tagName: 'BODY' }, preventDefault() {} } as unknown as KeyboardEvent;
		const scope = { querySelector: () => null, querySelectorAll: () => [] } as unknown as Document;
		handleAppShortcut(event, player as AppPlayer, { isOpen: () => false, open() {} }, scope);
	}

	const deck = () => {
		if (!mounted) throw new Error('No song is open');
		return mounted.deck;
	};
	const at = (song: string | undefined) => player.queue.snapshot.tracks.indexOf(named(player.queue.snapshot.tracks, song));
	const queueIds = () => player.queue.snapshot.tracks.map(({ id }) => id as string);
	function playList(rows: CatalogueTrack[]) {
		const current = currentTrack(player.queue.snapshot)?.id;
		if (rows.some((track) => track.available && playId(track) === current)) return player.media.playCurrent();
		return playAll(player as AppPlayer, owner.ownAll(rows));
	}
	const steps: Record<string, (step: Step) => unknown> = {
		'play': () => player.media.playCurrent(),
		'pause': () => player.media.pauseCurrent(),
		'next': () => press('n'),
		'system-next': () => {
			const next = systemActions?.get('nexttrack');
			if (!next) throw new Error('The lock screen has no Next');
			next();
		},
		'system-previous': () => {
			const previous = systemActions?.get('previoustrack');
			if (!previous) throw new Error('The lock screen has no Previous');
			previous();
		},
		'previous': () => press('p'),
		'restart': () => press('0'),
		'jump-back': () => press('j'),
		'jump-forward': () => press('l'),
		'shuffle-upcoming': () => press('s'),
		'press-repeat': () => press('r'),
		'seek': ({ to }) => player.media.seek(player.media.attachmentVersion, to!),
		'press-mute': () => press('m'),
		'set-volume': ({ to }) => player.media.sound.setVolume(to!),
		'set-speed': ({ to }) => player.media.speed.set(to!),
		'sleep-at-end-of-song': () => player.media.sleepTimer.start({ kind: 'end-of-track' }, ''),
		'pick': ({ song }) => { claimPlay(); player.playQueued(at(song)); },
		'move': ({ song, to }) => player.moveQueuedTrack(at(song), to!),
		'remove': ({ song }) => player.removeQueuedTrack(at(song)),
		'clear': () => player.clearQueuedTracks(),
		'play-release': ({ release, from }) => {
			const rows = owner.ownAll(named(library.releases, release).songs.map(row));
			return from ? playTracks(player as AppPlayer, rows, rows.find(({ track_id }) => track_id === from), from as PickedId) : playList(rows);
		},
		'play-playlist': ({ songs }) => playList(songs!.map(row).filter((track) => track.available)),
		'play-next': ({ songs }) => enqueueNext(player as AppPlayer, owner.ownAll(songs!.map(row))),
		'add-to-queue': ({ songs }) => enqueueTracks(player as AppPlayer, owner.ownAll(songs!.map(row))),
		'hide': ({ songs }) => {
			const recordings = songs!.map((id) => row(id).mbid);
			vi.spyOn(hidden, 'isBlocked').mockImplementation(({ recordingMbid }) => recordings.includes(recordingMbid!));
		},
		'refuse': ({ songs }) => { refused = songs!.map((id) => named(library.songs, id).id); },
		'listen': ({ seconds }) => deck().listen(seconds!),
		'finish': async ({ buffered }) => {
			const audio = deck();
			audio.buffered = range(buffered ? audio.duration : 0);
			// Give the player time to request the next song and act on the reply before ended.
			for (const left of [3, 1]) {
				if (audio.duration - audio.currentTime <= left) continue;
				audio.listen(audio.duration - audio.currentTime - left);
				await settle();
			}
			audio.finish();
		},
		'reopen': () => {
			mounted?.deck.pause();
			mounted = undefined;
			player.destroy();
			start();
		}
	};

	start();
	onTestFinished(() => player.destroy());
	return {
		async given({ queue, current, playback, position }: State) {
			const tracks = queue.map((id) => queuedTrack(row(id)));
			if (tracks.length) player.replaceQueue(selectTrack(createQueue(tracks), queue.indexOf(current!)));
			if (playback === 'playing' || position) {
				await player.media.playCurrent();
				await settle();
				deck().listen(Number(position));
				if (playback === 'paused') player.media.pauseCurrent();
			}
			await settle();
		},
		async run(step: Step) {
			opens = [];
			const act = steps[step.do];
			if (!act) throw new Error(`Unknown step "${step.do}"`);
			await act(step);
			await settle();
		},
		observe() {
			const { queue, media } = player;
			const position = mounted?.deck.currentTime ?? 0;
			return {
				queue: queueIds(), current: (currentTrack(queue.snapshot)?.id as string) ?? null,
				playback: player.transportStatus as string, position: mounted?.deck.ended ? 'end' as const : position,
				repeat: get(media.repeat) as string, opens,
				volume: mounted?.deck.volume, muted: mounted?.deck.muted, speed: mounted?.deck.playbackRate, sounding: decks.filter(({ paused }) => !paused).map(({ song }) => song)
			};
		}
	};
}

const upcomingSorted = ({ queue, current }: State) => {
	const next = queue.indexOf(current!) + 1;
	return [...queue.slice(0, next), ...queue.slice(next).sort()];
};

function check(actual: ReturnType<ReturnType<typeof openClient>['observe']>, { upcomingReordered, ...want }: Expected, step: string) {
	const sounding = want.playback === 'playing' ? [want.current] : [];
	if (upcomingReordered) {
		expect(actual.queue, `${step} changes the order`).not.toEqual(want.queue);
		[actual.queue, want.queue] = [upcomingSorted(actual), upcomingSorted(want)];
	}
	expect(actual, step).toMatchObject({ ...want, sounding });
}

// The player imports this the first time it opens a song.
beforeAll(() => import('./browserPlaybackSession.js'));
afterEach(() => vi.restoreAllMocks());

test.each(scenarios)('$id: $title', async ({ given, steps }) => {
	vi.spyOn(hidden, 'known').mockResolvedValue(true);
	// The others also prove that the player works in a browser without lock screen controls.
	const usesSystemActions = steps.some((step) => step.do === 'system-next' || step.do === 'system-previous');
	const client = openClient(usesSystemActions ? captureSystemActions() : undefined);
	await client.given(given);
	check(client.observe(), given, 'given');
	for (const [index, step] of steps.entries()) {
		const { upcomingReordered, ...unchanged } = step.expect;
		// A fair shuffle can repeat the order. The first draw does that and the second moves a song, so neither is left to chance.
		const draws = upcomingReordered ? [0.999, 0] : [undefined];
		for (const [press, draw] of draws.entries()) {
			if (draw !== undefined) vi.spyOn(Math, 'random').mockReturnValue(draw);
			await client.run(step);
			const actual = client.observe();
			// Check everything else before pressing again.
			const retry = press < draws.length - 1 && isDeepStrictEqual(actual.queue, unchanged.queue);
			check(actual, retry ? unchanged : step.expect, `step ${index + 1}: ${step.do}`);
			if (!retry) break;
		}
	}
});
