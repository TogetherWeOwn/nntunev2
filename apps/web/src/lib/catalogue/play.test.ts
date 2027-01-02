import { createTestListener } from '../listener/testing.js';
import type { OwnedTrack } from './play.js';
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import { AUTH_GENERATION_KEY, type AccountSession } from '../auth-fence.js';
import * as auth from '../auth-fence.js';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import type { CatalogueTrack } from './client.js';
import type { PickedId } from './ids.js';
import { playRows } from '../library/play-rows.js';
import { hidden } from '../settings/hidden.svelte.js';
import { clearToasts, readToasts } from '../shell/toasts.js';
import { claimPlay } from '../latest.js';
import { enqueueNext, enqueueTracks, playAll, playId, playSong, playTracks, resumeTrack } from './play.js';
import { createPlayerController } from '../player/controller.svelte.js';
import { onToasts } from '../shell/toasts.js';
import { catalogueRow, libraryItemRow, libraryItemTrack, unknownPlayRow } from './track-rows.js';

const session = vi.hoisted(() => ({ read: (): Promise<string | null> => Promise.resolve(null) }));
vi.mock('../library/session-verification.js', () => ({ readSessionBinding: () => session.read() }));

const raw = (mbid: string, available: boolean, track_id?: string): CatalogueTrack => ({
	mbid, title: `T ${mbid}`, artist: 'A', artist_mbid: null, release_mbid: null, release: 'R', year: null, duration_ms: null,
	medium_no: null, track_no: null, art_url: null, available, ...(track_id && { track_id })
});

const { owner } = createTestListener();
const row = (...args: Parameters<typeof raw>) => owner.own(raw(...args));
const forSession = (session: AccountSession, ...ids: string[]) => createTestListener({ session }).owner.ownAll(ids.map(id => raw(id, true)));

const picked = 'pressed' as PickedId;
const firstId = playId(row('a', true));
// @ts-expect-error Play and Shuffle could start a hidden song if the first song's id passed as a pressed one.
const notPicked: PickedId = firstId;
void notPicked;

beforeEach(() => void vi.spyOn(hidden, 'known').mockResolvedValue(true));

describe('playTracks', () => {
	it('queues only available tracks and starts the chosen one', async () => {
		const queue = createQueueController(createQueue([{ id: 'old', title: 'Old', artist: '', streamUrl: '' }]));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const player = { queue, media: { playSelected } } as never;
		await playTracks(player, [row('a', true), row('b', false), row('c', true)], row('c', true), picked);
		const [base, index] = playSelected.mock.calls[0];
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['old', 'a', 'c']);
		expect(index).toBe(2);
		expect(queue.hasLibraryTrack('c')).toBe(true);
	});

	it('queues and plays the published track id when the API gives one', async () => {
		const queue = createQueueController(createQueue([]));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		await playTracks({ queue, media: { playSelected } } as never, [row('a', true, 'track-a'), row('b', true)], row('a', true, 'track-a'), picked);
		const [base, index] = playSelected.mock.calls[0];
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['track-a', 'b']);
		expect(index).toBe(0);
		expect(queue.hasLibraryTrack('track-a')).toBe(true);
	});

	it('plays a song listed twice in both places, from the copy chosen', async () => {
		const queue = createQueueController(createQueue([]));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const again = row('n', true);
		await playTracks({ queue, media: { playSelected } } as never, [row('c', true), row('n', true), again, row('c', true)], again, picked);
		const [base, index] = playSelected.mock.calls[0];
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['c', 'n', 'n', 'c']);
		expect(index).toBe(2);
	});

	it('ignores an unavailable start row', async () => {
		const playSelected = vi.fn();
		await playTracks({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, [row('a', false)], row('a', false), picked);
		expect(playSelected).not.toHaveBeenCalled();
	});
});

describe('where a list starts', () => {
	afterEach(() => vi.restoreAllMocks());
	const rows = [row('off', false), row('a', true), row('b', true), row('c', true)];

	it.each([
		['Play skips hidden songs', ['a'], playAll, 'b'],
		['Play starts on the first song when all of them are hidden', ['a', 'b', 'c'], playAll, 'a'],
		['a hidden song the member picks still plays', ['a'], (player: never, tracks: typeof rows) => playTracks(player, tracks, tracks[1], picked), 'a'],
		['a pick that is not in the list starts nothing', [], (player: never, tracks: typeof rows) => playTracks(player, tracks, undefined, picked), undefined]
	] as const)('%s', async (_, blocked: readonly string[], play, start) => {
		vi.spyOn(hidden, 'isBlocked').mockImplementation(({ recordingMbid }) => blocked.includes(recordingMbid!));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		await play({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, rows);
		const [base, index] = playSelected.mock.calls[0] ?? [];
		expect(base?.tracks[index].id).toBe(start);
		if (base) expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['a', 'b', 'c']);
	});

	it('Play on one song starts it at once, without asking for the hidden list', async () => {
		vi.spyOn(hidden, 'isBlocked').mockReturnValue(true);
		const load = vi.spyOn(hidden, 'load').mockReturnValue(new Promise(() => {})), playSelected = vi.fn().mockResolvedValue(undefined);
		await playSong({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, rows[1]!);
		expect(playSelected.mock.calls[0]?.[0].tracks.map(({ id }: { id: string }) => id)).toEqual(['a']);
		expect(load).not.toHaveBeenCalled();
	});

	it.each([
		['has left the list', row('old', true)],
		['is in the list but can no longer play there', row('off', true)]
	])('a pick that %s starts nothing, even when the queue can play it', async (_, pick) => {
		const queue = createQueueController(createQueue([{ id: 'old', title: 'Old', artist: '', streamUrl: '' }]));
		queue.adoptCatalogueTracks(['old', 'off']);
		const before = queue.snapshot;
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const earlier = claimPlay();
		await playTracks({ queue, media: { playSelected } } as never, rows, pick, picked);
		expect(queue.sourceForQueuedPlay(playId(pick))).not.toBeNull();
		expect(playSelected).not.toHaveBeenCalled();
		expect(queue.snapshot).toBe(before);
		expect(queue.hasLibraryTrack('a')).toBe(false);
		expect(earlier()).toBe(true);
	});
});

describe('while the hidden list is late or failed', () => {
	beforeEach(() => void vi.mocked(hidden.known).mockResolvedValue(false));
	afterEach(() => { clearToasts(); vi.restoreAllMocks(); });
	const [a, b] = [row('a', true), row('b', true)];

	it.each([
		['Play starts nothing and says so', (player: never) => playAll(player, [a, b]), undefined],
		['Play in the library starts nothing and says so', (player: never) => playRows(player, [a, b].map((track, index) => catalogueRow(track, index))), undefined],
		['a picked row plays', (player: never) => playTracks(player, [a, b], b, picked), 'b'],
		['a picked library row plays', (player: never) => playRows(player, [a, b].map((track, index) => catalogueRow(track, index)), 'b' as PickedId), 'b'],
		['a button for one song plays it', (player: never) => playSong(player, a), 'a'],
		['Play on a one-song list starts nothing and says so', (player: never) => playAll(player, [a]), undefined],
		['Play with one song left to play starts nothing and says so', (player: never) => playAll(player, [row('off', false), b]), undefined],
		['Play in the library with one song twice starts nothing and says so', (player: never) => playRows(player, [a, a].map((track, index) => catalogueRow(track, index))), undefined]
	] as const)('%s', async (_, play, start) => {
		const playSelected = vi.fn().mockResolvedValue(undefined);
		await play({ queue: createQueueController(createQueue([])), media: { playSelected } } as never);
		const [base, index] = playSelected.mock.calls[0] ?? [];
		expect(base?.tracks[index].id).toBe(start);
		expect(readToasts()).toHaveLength(start ? 0 : 1);
	});

	it.each([true, false])('discards Library Play during sign-out and accepts the next press if sign-out fails (hidden list ready: %s)', async (ready) => {
		const transition = Promise.withResolvers<boolean>();
		vi.spyOn(auth, 'signingIn').mockReturnValueOnce(transition.promise);
		vi.mocked(hidden.known).mockResolvedValueOnce(ready);
		const playSelected = vi.fn(), rows = [catalogueRow(a, 0)];
		const player = { queue: createQueueController(createQueue([])), media: { playSelected } } as never;
		const pressed = playRows(player, rows);
		await new Promise((resolve) => setTimeout(resolve, 0));
		expect(readToasts()).toEqual([]);
		transition.resolve(true);
		await pressed;
		expect(readToasts().map(({ message }) => message)).toEqual(['We couldn’t do that. Try again.']);
		expect(playSelected).not.toHaveBeenCalled();
		vi.mocked(hidden.known).mockResolvedValue(true);
		await playRows(player, rows);
		expect(playSelected).toHaveBeenCalledOnce();
	});

	it('tells a member the server has signed out to sign in', async () => {
		vi.spyOn(hidden, 'signedOut', 'get').mockReturnValue(true);
		await playAll({ queue: createQueueController(createQueue([])), media: {} } as never, [a, b]);
		expect(readToasts().map(({ message }) => message)).toEqual(['You’re signed out. Sign in to play.']);
	});

	it('says nothing to the next listener when the one who pressed has left', async () => {
		const lifetime = new AbortController(), wait = Promise.withResolvers<boolean>();
		const asker = { generation: 'synthetic', signal: lifetime.signal, isCurrent: () => !lifetime.signal.aborted, run: async (work: () => unknown) => work() } as AccountSession;
		vi.mocked(hidden.known).mockReturnValue(wait.promise);
		const playSelected = vi.fn();
		const pressed = playAll({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, forSession(asker, 'a', 'b'));
		lifetime.abort();
		wait.resolve(false);
		await pressed;
		expect(playSelected).not.toHaveBeenCalled();
		expect(readToasts()).toEqual([]);
	});
});

describe('after another listener signs in', () => {
	const binding = 'A'.repeat(43);
	function listener() {
		const lifetime = new AbortController();
		const account = { generation: 'synthetic', signal: lifetime.signal, isCurrent: () => !lifetime.signal.aborted, run: async (work: () => unknown) => work() } as AccountSession;
		return { account, leave: () => lifetime.abort() };
	}
	const actions: [string, (player: never, tracks: OwnedTrack[]) => Promise<void>][] = [
		['Play', (player, tracks) => playAll(player, tracks)],
		['Add to queue', (player, tracks) => enqueueTracks(player, tracks)],
		['Play on one song', (player, tracks) => playSong(player, tracks[0]!)],
		['Play next', enqueueNext]
	];
	const open = () => {
		const fetchFn: typeof fetch = async (_, init) => {
			const { session_id, track_id } = JSON.parse(String(init?.body));
			return Response.json({ sessionBinding: binding, playbackSessionId: session_id, trackId: track_id, playId: 'synthetic', durationMs: 120_000 });
		};
		const player = createPlayerController(createQueue([]), { flush: async () => {} }, undefined, { fetchFn });
		onTestFinished(() => player.destroy());
		return { player, queued: () => player.queue.snapshot.tracks.map(({ id }) => id) };
	};

	it('resumes the selected song after its queue-time session read failed', async () => {
		const { player } = open(), { account } = listener();
		session.read = async () => { throw new Error('Offline'); };
		await enqueueTracks(player as never, forSession(account, 'a'));
		expect(player.queue.snapshot.tracks[0]?.id).toBe('a');
		expect(player.selection.streamUrl).toBe('');
		session.read = async () => binding;
		await resumeTrack(player as never, account);
		expect(player.selection.streamUrl).toContain('/v1/plays/media/a/');
	});

	it('resumes the same entry when a song is added during the session read', async () => {
		const { player, queued } = open(), { account } = listener();
		session.read = async () => null;
		await enqueueTracks(player as never, forSession(account, 'a'));
		const reply = Promise.withResolvers<string | null>();
		session.read = () => reply.promise;
		const pending = resumeTrack(player as never, account);
		session.read = async () => binding;
		await enqueueTracks(player as never, forSession(account, 'b'));
		expect(queued()).toEqual(['a', 'b']);
		reply.resolve(binding);
		await pending;
		expect(player.selection.streamUrl).toContain('/v1/plays/media/a/');
		expect(queued()).toEqual(['a', 'b']);
	});

	it('cancels both Add to queue and the following Play when the listener changes during verification', async () => {
		const { player, queued } = open(), first = listener(), next = listener();
		session.read = async () => null;
		await enqueueTracks(player as never, forSession(first.account, 'a'));
		const reply = Promise.withResolvers<string | null>();
		session.read = () => reply.promise;
		const add = enqueueTracks(player as never, forSession(first.account, 'b'));
		const play = resumeTrack(player as never, first.account);
		first.leave();
		player.purgeAtAuthBoundary();
		session.read = async () => binding;
		await enqueueTracks(player as never, forSession(next.account, 'c'));
		reply.resolve(binding);
		await Promise.all([add, play]);
		expect(queued()).toEqual(['c']);
		expect(player.selection.streamUrl).toBe('');
	});

	it('does not resume a replacement entry with the same song ID', async () => {
		const { player } = open(), { account } = listener();
		session.read = async () => null;
		await enqueueTracks(player as never, forSession(account, 'a'));
		const reply = Promise.withResolvers<string | null>();
		session.read = () => reply.promise;
		const pending = resumeTrack(player as never, account);
		player.replaceQueue(createQueue([]));
		session.read = async () => binding;
		await enqueueTracks(player as never, forSession(account, 'a'));
		reply.resolve(binding);
		await pending;
		expect(player.selection.streamUrl).toBe('');
	});

	it('keeps Pause in effect when the session retry succeeds', async () => {
		const { player } = open(), { account } = listener();
		session.read = async () => null;
		await enqueueTracks(player as never, forSession(account, 'a'));
		const reply = Promise.withResolvers<string | null>();
		session.read = () => reply.promise;
		const pending = resumeTrack(player as never, account);
		player.media.pauseCurrent();
		reply.resolve(binding);
		await pending;
		expect(player.selection.streamUrl).toBe('');
		await resumeTrack(player as never, account);
		expect(player.selection.streamUrl).toContain('/v1/plays/media/a/');
	});

	it.each(actions)('%s takes the new listener’s songs and none of the earlier one’s', async (_, press) => {
		const { player, queued } = open(), a = listener(), b = listener();
		session.read = async () => binding;
		await press(player as never, forSession(a.account, 'a'));
		expect(queued()).toEqual(['a']);
		a.leave();
		expect(queued()).toEqual([]);
		await press(player as never, forSession(a.account, 'a'));
		await press(player as never, [raw('a', true) as OwnedTrack]);
		expect(queued()).toEqual([]);
		await press(player as never, forSession(b.account, 'b'));
		expect(queued()).toEqual(['b']);
		await press(player as never, forSession(a.account, 'a'));
		expect(queued()).toEqual(['b']);
	});

	it.each(actions)('%s waiting on the server when its listener leaves changes nothing', async (_, press) => {
		const { player, queued } = open(), a = listener(), reply = Promise.withResolvers<string | null>();
		session.read = () => reply.promise;
		const pressed = press(player as never, forSession(a.account, 'a'));
		a.leave();
		reply.resolve(binding);
		await pressed;
		expect(queued()).toEqual([]);
	});

	it.each(actions)('%s changes nothing and says so when the browser cannot tell whose it is, and works on the next press', async (_, press) => {
		const { player, queued } = open(), a = listener(), said: string[] = [];
		onTestFinished(onToasts((toasts) => said.splice(0, said.length, ...toasts.map(({ message }) => message))));
		const before = said.length, run = a.account.run;
		session.read = async () => binding;
		player.bindBrowserPlayback(a.account, binding);
		a.account.run = async () => undefined;
		await press(player as never, forSession(a.account, 'a'));
		expect(queued()).toEqual([]);
		expect(said.slice(before)).toEqual(['We couldn’t do that. Try again.']);
		a.account.run = run;
		await press(player as never, forSession(a.account, 'a'));
		expect(queued()).toEqual(['a']);
		expect(said.slice(before)).toHaveLength(1);
	});

	it.each(actions)('%s neither queues for nor binds a session that the browser can no longer vouch for', async (_, press) => {
		const { player, queued } = open(), a = listener(), said = vi.fn();
		// The cookie of B is there, and the caches tell only when they are asked again.
		session.read = async () => { a.account.run = async () => void a.leave(); return binding; };
		onTestFinished(onToasts(said));
		said.mockClear();
		await press(player as never, forSession(a.account, 'a'));
		expect(queued()).toEqual([]);
		expect(player.needsBrowserSession).toBe(true);
		expect(said).not.toHaveBeenCalled();
	});

	it('more songs that nobody asked for stay away without a word when the browser cannot tell whose it is', async () => {
		const { player, queued } = open(), a = listener(), said = vi.fn();
		a.account.run = async () => undefined;
		session.read = async () => binding;
		onTestFinished(onToasts(said));
		said.mockClear();
		await enqueueTracks(player as never, forSession(a.account, 'a'), 'autoplay');
		expect(queued()).toEqual([]);
		expect(said).not.toHaveBeenCalled();
	});

	it.each(actions)('%s stays refused until the server verifies the new listener', async (_, press) => {
		const { player, queued } = open(), b = listener();
		player.purgeAtAuthBoundary();
		session.read = async () => null;
		await press(player as never, forSession(b.account, 'b'));
		expect(queued()).toEqual([]);
		session.read = async () => binding;
		await press(player as never, forSession(b.account, 'b'));
		expect(queued()).toEqual(['b']);
	});

	it.each(actions)('%s works when an empty library already bound the new listener', async (_, press) => {
		const { player, queued } = open(), b = listener();
		player.purgeAtAuthBoundary();
		player.bindBrowserPlayback(b.account, binding);
		expect(player.reconcileLibrary([], () => true)).toBe(true);
		await press(player as never, forSession(b.account, 'b'));
		expect(queued()).toEqual(['b']);
	});

	it.each(actions)('%s without an owner stays refused after the new listener plays, even for the same songs', async (_, press) => {
		const { player, queued } = open(), b = listener();
		session.read = async () => binding;
		player.purgeAtAuthBoundary();
		await playAll(player as never, forSession(b.account, 'b', 'c'));
		expect(player.reconcileLibrary([...player.queue.snapshot.tracks], () => true)).toBe(true);
		await press(player as never, [raw('a', true) as OwnedTrack]);
		await press(player as never, [raw('c', true) as OwnedTrack]);
		expect(queued()).toEqual(['b', 'c']);
		expect(player.queue.snapshot.currentIndex).toBe(0);
		expect(player.moveQueuedTrack(1, 0)).toBe(true);
		expect(player.removeQueuedTrack(0)).toBe(true);
		expect(queued()).toEqual(['b']);
		expect(player.reconcileLibrary([{ id: 'own' }, ...player.queue.snapshot.tracks], () => true)).toBe(true);
		await press(player as never, [raw('c', true) as OwnedTrack]);
		expect(queued()).not.toContain('c');
		await press(player as never, forSession(b.account, 'c'));
		expect(queued()).toContain('c');
	});

	describe('in a tab that has no session for whoever pressed', () => {
		const fromTab = (name: string) => {
			const { account } = listener();
			account.isCurrent = () => window.localStorage.getItem(AUTH_GENERATION_KEY) === name.toUpperCase();
			return forSession(account, name);
		};
		const signIn = (who: string) => window.localStorage.setItem(AUTH_GENERATION_KEY, who);
		beforeEach(() => {
			const entries = new Map<string, string>();
			vi.stubGlobal('window', Object.assign(new EventTarget(), {
				localStorage: { getItem: (key: string) => entries.get(key) ?? null, setItem: (key: string, value: string) => void entries.set(key, value), removeItem: (key: string) => void entries.delete(key) }
			}));
			vi.stubGlobal('caches', { keys: async () => [] });
			session.read = async () => binding;
			signIn('B');
		});
		afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

		it.each(['the hidden list arrives', 'the wait for it runs out'])('Play changes nothing for the next listener when %s, and their own press works', async (ends) => {
			vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
			const { player, queued } = open(), list = Promise.withResolvers<void>();
			const load = vi.spyOn(hidden, 'load').mockReturnValue(list.promise);
			onTestFinished(() => load.mockRestore());
			const pressed = playAll(player as never, fromTab('b'));
			signIn('A');
			if (ends === 'the hidden list arrives') list.resolve();
			else await vi.advanceTimersByTimeAsync(2_000);
			await pressed;
			expect(queued()).toEqual([]);
			list.resolve();
			await playAll(player as never, fromTab('a'));
			expect(queued()).toEqual(['a']);
		});

		it.each(actions)('%s waiting on the server changes nothing for the next listener', async (_, press) => {
			const { player, queued } = open(), reply = Promise.withResolvers<string | null>(), asked = Promise.withResolvers<void>();
			const load = vi.spyOn(hidden, 'load').mockResolvedValue();
			onTestFinished(() => load.mockRestore());
			session.read = () => { asked.resolve(); return reply.promise; };
			const pressed = press(player as never, fromTab('b'));
			await asked.promise;
			signIn('A');
			reply.resolve(binding);
			await pressed;
			expect(queued()).toEqual([]);
			await press(player as never, fromTab('a'));
			expect(queued()).toEqual(['a']);
		});
	});
});

const artist = '10000000-0000-4000-8000-000000000001';
const release = '30000000-0000-4000-8000-000000000001';
const songTrack: CatalogueTrack = {
	mbid: '40000000-0000-4000-8000-000000000001', title: 'Coral', artist: 'Mira', artist_mbid: artist, release_mbid: release,
	release: 'Reef', year: 2024, duration_ms: 181_000, medium_no: 1, track_no: 1, art_url: null, available: false
};
const recentPlay = { key: 'Job_A:Play_A', trackId: 'Job_A', playedAt: new Date(1_700_000_000_000) };

describe('catalogueRow', () => {
	it('links the artist, keeps availability and plays by the id the player queues', () => {
		const row = catalogueRow({ ...songTrack, track_id: '50000000-0000-4000-8000-000000000001' }, 0);
		expect(row).toMatchObject({ id: '50000000-0000-4000-8000-000000000001', artistHref: `/artist/${artist}`, album: 'Reef', playable: false });
		expect(row).toHaveProperty('albumHref', `/album/${release}`);
		expect(catalogueRow({ ...songTrack, artist_mbid: null }, 0)).not.toHaveProperty('artistHref');
	});
});

describe('library rows', () => {
	const item = { id: 'rec-1', title: 'Coral', artist: 'Mira', release: 'Reef', release_mbid: release, duration_ms: 90_000 };

	it('a library item is playable, and a play gives it its own key and date', () => {
		expect(libraryItemRow(item)).toMatchObject({ key: 'rec-1', id: 'rec-1', title: 'Coral', album: 'Reef', durationMs: 90_000, playable: true });
		expect(libraryItemRow(item)).not.toHaveProperty('addedAt');
		expect(libraryItemRow(item, recentPlay)).toMatchObject({ key: 'Job_A:Play_A', id: 'rec-1', addedAt: 1_700_000_000 });
	});

	it('queues under the row id', () => {
		expect(playId(libraryItemTrack(item))).toBe(libraryItemRow(item).id);
		expect(libraryItemTrack({ id: 'bare' })).toMatchObject({ title: 'bare', artist: null, duration_ms: null, available: true });
	});

	it('a play missing from the library is an unplayable unknown track', () => {
		expect(unknownPlayRow(recentPlay)).toMatchObject({ id: 'Job_A', title: 'Unknown track', playable: false, addedAt: 1_700_000_000 });
	});
});

describe('enqueueNext', () => {
	it('puts the available tracks right after the one playing', async () => {
		const queue = createQueueController(createQueue([
			{ id: 'now', title: 'Now', artist: '', streamUrl: '' }, { id: 'later', title: 'Later', artist: '', streamUrl: '' }
		]));
		const replaceQueue = vi.fn((_next: { tracks: { id: string }[] }) => true);
		const announceQueue = vi.fn();
		await enqueueNext({ queue, replaceQueue, announceQueue } as never, [row('a', true), row('b', false)]);
		expect(replaceQueue.mock.calls[0]![0].tracks.map((track) => track.id)).toEqual(['now', 'a', 'later']);
		expect(announceQueue).toHaveBeenCalledWith('T a will play next.', true);
	});

	it('does not promise another play when the queued copies only gain their identity', async () => {
		const copy = { id: 'a', title: 'A', artist: '', streamUrl: '' };
		const queue = createQueueController(createQueue([copy, { ...copy, id: 'b' }, copy]));
		const replaceQueue = vi.fn(() => true);
		const announceQueue = vi.fn();
		await enqueueNext({ queue, replaceQueue, announceQueue } as never, [row('recording', true, 'a')]);
		expect(replaceQueue).toHaveBeenCalledWith({
			tracks: [{ ...copy, recordingMbid: 'recording' }, { ...copy, id: 'b' }, { ...copy, recordingMbid: 'recording' }], currentIndex: 0
		});
		expect(announceQueue).toHaveBeenCalledWith('Already next in the queue.', true);
	});

	it('says so, and queues nothing, when the song is already playing or next', async () => {
		const queue = createQueueController(createQueue([
			{ id: 'a', title: 'A', artist: '', streamUrl: '' }, { id: 'b', title: 'B', artist: '', streamUrl: '' }
		]));
		const replaceQueue = vi.fn(() => true);
		const announceQueue = vi.fn();
		await enqueueNext({ queue, replaceQueue, announceQueue } as never, [row('a', true, 'a'), row('b', true, 'b')]);
		expect(replaceQueue).not.toHaveBeenCalled();
		expect(announceQueue).toHaveBeenCalledWith('Already next in the queue.', true);
	});
});
