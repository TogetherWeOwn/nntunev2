import { afterEach, describe, expect, it, onTestFinished, vi } from 'vitest';
import type { ListenerOwner } from '../listener/ownership.js';
import { createTestListener } from '../listener/testing.js';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import type { CatalogueTrack } from './client.js';
import type { PickedId } from './ids.js';
import { hiddenFor } from '../settings/hidden.svelte.js';
import { claimPlay, enqueueNext, enqueueTracks, playAll, playCollection, playId, playSong, playTracks, type OwnedTrack } from './play.js';
import { createPlayerController } from '../player/controller.svelte.js';
import { catalogueRow, libraryItemRow, libraryItemTrack, unknownPlayRow } from './track-rows.js';

const session = vi.hoisted(() => ({ read: (): Promise<string | null> => Promise.resolve(null) }));
vi.mock('../library/session-verification.js', () => ({ readSessionBinding: () => session.read() }));

const row = (mbid: string, available: boolean, track_id?: string): CatalogueTrack => ({
	mbid, title: `T ${mbid}`, artist: 'A', artist_mbid: null, release_mbid: null, release: 'R', year: null, duration_ms: null,
	medium_no: null, track_no: null, art_url: null, available, ...(track_id && { track_id })
});
const ownedRow = (owner: ListenerOwner, mbid: string, available: boolean, track_id?: string): OwnedTrack =>
	owner.own(row(mbid, available, track_id));

const picked = 'pressed' as PickedId;
const firstId = playId(row('a', true));
// @ts-expect-error Play and Shuffle could start a hidden song if the first song's id passed as a pressed one.
const notPicked: PickedId = firstId;
void notPicked;

describe('playTracks', () => {
	it('queues only available tracks and starts the chosen one', async () => {
		const { owner } = createTestListener();
		const queue = createQueueController(createQueue([{ id: 'old', title: 'Old', artist: '', streamUrl: '' }]));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const player = { queue, media: { playSelected } } as never;
		const list = [ownedRow(owner, 'a', true), ownedRow(owner, 'b', false), ownedRow(owner, 'c', true)];
		await playTracks(player, list, list[2], picked);
		const [base, index] = playSelected.mock.calls[0];
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['old', 'a', 'c']);
		expect(index).toBe(2);
		expect(queue.hasLibraryTrack('c')).toBe(true);
	});

	it('queues and plays the published track id when the API gives one', async () => {
		const { owner } = createTestListener();
		const queue = createQueueController(createQueue([]));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const first = ownedRow(owner, 'a', true, 'track-a');
		await playTracks({ queue, media: { playSelected } } as never, [first, ownedRow(owner, 'b', true)], first, picked);
		const [base, index] = playSelected.mock.calls[0];
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['track-a', 'b']);
		expect(index).toBe(0);
		expect(queue.hasLibraryTrack('track-a')).toBe(true);
	});

	it('ignores an unavailable start row', async () => {
		const { owner } = createTestListener();
		const playSelected = vi.fn();
		const off = ownedRow(owner, 'a', false);
		await playTracks({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, [off], off, picked);
		expect(playSelected).not.toHaveBeenCalled();
	});
});

describe('where a list starts', () => {
	afterEach(() => vi.restoreAllMocks());

	it.each([
		['Play skips hidden songs', ['a'], (player: never, tracks: readonly OwnedTrack[]) => playAll(player, tracks), 'b'],
		['Play starts on the first song when all of them are hidden', ['a', 'b', 'c'], (player: never, tracks: readonly OwnedTrack[]) => playAll(player, tracks), 'a'],
		['a hidden song the member picks still plays', ['a'], (player: never, tracks: readonly OwnedTrack[]) => playTracks(player, tracks, tracks[1], picked), 'a'],
		['a pick that is not in the list starts nothing', [], (player: never, tracks: readonly OwnedTrack[]) => playTracks(player, tracks, undefined, picked), undefined]
	] as const)('%s', async (_, blocked: readonly string[], play, start) => {
		const { owner } = createTestListener();
		const rows = [ownedRow(owner, 'off', false), ownedRow(owner, 'a', true), ownedRow(owner, 'b', true), ownedRow(owner, 'c', true)];
		const hiddenStore = hiddenFor(owner);
		vi.spyOn(hiddenStore, 'load').mockResolvedValue();
		vi.spyOn(hiddenStore, 'isBlocked').mockImplementation(({ recordingMbid }) => blocked.includes(recordingMbid!));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		await play({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, rows);
		const [base, index] = playSelected.mock.calls[0] ?? [];
		expect(base?.tracks[index].id).toBe(start);
		if (base) expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['a', 'b', 'c']);
	});

	it('Play on one song starts it at once, without asking for the hidden list', async () => {
		const { owner } = createTestListener();
		const hidden = hiddenFor(owner);
		vi.spyOn(hidden, 'isBlocked').mockReturnValue(true);
		const load = vi.spyOn(hidden, 'load').mockReturnValue(new Promise(() => {})), playSelected = vi.fn().mockResolvedValue(undefined);
		await playSong({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, ownedRow(owner, 'a', true));
		expect(playSelected.mock.calls[0]?.[0].tracks.map(({ id }: { id: string }) => id)).toEqual(['a']);
		expect(load).not.toHaveBeenCalled();
	});

	it.each([
		['has left the list', row('old', true)],
		['is in the list but can no longer play there', row('off', true)]
	])('a pick that %s starts nothing, even when the queue can play it', async (_, pick) => {
		const { owner } = createTestListener();
		const rows = [ownedRow(owner, 'off', false), ownedRow(owner, 'a', true), ownedRow(owner, 'b', true), ownedRow(owner, 'c', true)];
		const ownedPick = owner.own(pick);
		const queue = createQueueController(createQueue([{ id: 'old', title: 'Old', artist: '', streamUrl: '' }]));
		queue.adoptCatalogueTracks(['old', 'off']);
		const before = queue.snapshot;
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const earlier = claimPlay();
		await playTracks({ queue, media: { playSelected } } as never, rows, ownedPick, picked);
		expect(queue.sourceForQueuedPlay(playId(ownedPick))).not.toBeNull();
		expect(playSelected).not.toHaveBeenCalled();
		expect(queue.snapshot).toBe(before);
		expect(queue.hasLibraryTrack('a')).toBe(false);
		expect(earlier()).toBe(true);
	});
});

describe('after another listener signs in', () => {
	const binding = 'A'.repeat(43);
	function makeListener(onStale?: () => void) {
		const created = createTestListener({ onStale });
		vi.spyOn(hiddenFor(created.owner), 'load').mockResolvedValue();
		return created;
	}
	const listActions: [string, (player: never, tracks: readonly OwnedTrack[]) => Promise<void>][] = [
		['Play', (player, tracks) => playAll(player, tracks)],
		['Add to queue', (player, tracks) => enqueueTracks(player, tracks)],
		['Play next', enqueueNext]
	];
	const actions: typeof listActions = [...listActions, ['Play on one song', (player, tracks) => playSong(player, tracks[0]!)]];
	const open = () => {
		const fetchFn: typeof fetch = async (_, init) => {
			const { session_id, track_id } = JSON.parse(String(init?.body));
			return Response.json({ sessionBinding: binding, playbackSessionId: session_id, trackId: track_id, playId: 'synthetic', durationMs: 120_000 });
		};
		const player = createPlayerController(createQueue([]), { flush: async () => {} }, undefined, { fetchFn });
		onTestFinished(() => player.destroy());
		return { player, queued: () => player.queue.snapshot.tracks.map(({ id }) => id) };
	};

	it.each(actions)('%s takes the new listener’s songs and none of the earlier one’s', async (_, press) => {
		const staleA = vi.fn();
		const { player, queued } = open(), a = makeListener(staleA), b = makeListener();
		session.read = async () => binding;
		await press(player as never, [ownedRow(a.owner, 'a', true)]);
		expect(queued()).toEqual(['a']);
		a.leave();
		expect(queued()).toEqual([]);
		await press(player as never, [ownedRow(a.owner, 'a', true)]);
		expect(staleA).toHaveBeenCalledTimes(1);
		await press(player as never, [row('a', true) as unknown as OwnedTrack]);
		expect(queued()).toEqual([]);
		await press(player as never, [ownedRow(b.owner, 'b', true)]);
		expect(queued()).toEqual(['b']);
		await press(player as never, [ownedRow(a.owner, 'a', true)]);
		expect(queued()).toEqual(['b']);
	});

	it.each(listActions)('%s rejects mixed-owner lists', async (_, press) => {
		const { player, queued } = open(), a = makeListener(), b = makeListener();
		session.read = async () => binding;
		await press(player as never, [ownedRow(a.owner, 'a', true), ownedRow(b.owner, 'b', true)]);
		expect(queued()).toEqual([]);
	});

	it('playCollection triggers stale reload instead of resuming a retired listener', async () => {
		const staleA = vi.fn();
		const a = makeListener(staleA);
		const playCurrent = vi.fn();
		const track = ownedRow(a.owner, 'a', true);
		a.leave();
		await playCollection({ media: { playCurrent } } as never, [track], true);
		expect(playCurrent).not.toHaveBeenCalled();
		expect(staleA).toHaveBeenCalledTimes(1);
	});

	it.each(actions)('%s waiting on the server when its listener leaves changes nothing', async (_, press) => {
		const { player, queued } = open(), a = makeListener(), reply = Promise.withResolvers<string | null>();
		session.read = () => reply.promise;
		const pressed = press(player as never, [ownedRow(a.owner, 'a', true)]);
		a.leave();
		reply.resolve(binding);
		await pressed;
		expect(queued()).toEqual([]);
	});

	it.each(actions)('%s stays refused until the server verifies the new listener', async (_, press) => {
		const { player, queued } = open(), b = makeListener();
		player.purgeAtAuthBoundary();
		session.read = async () => null;
		await press(player as never, [ownedRow(b.owner, 'b', true)]);
		expect(queued()).toEqual([]);
		session.read = async () => binding;
		await press(player as never, [ownedRow(b.owner, 'b', true)]);
		expect(queued()).toEqual(['b']);
	});

	it.each(actions)('%s works when an empty library already bound the new listener', async (_, press) => {
		const { player, queued } = open(), b = makeListener();
		player.purgeAtAuthBoundary();
		player.bindBrowserPlayback(b.session, binding);
		expect(player.reconcileLibrary([], () => true)).toBe(true);
		await press(player as never, [ownedRow(b.owner, 'b', true)]);
		expect(queued()).toEqual(['b']);
	});

	it.each(actions)('%s with a retired owner stays refused after the new listener plays, even for the same songs', async (_, press) => {
		const { player, queued } = open(), a = makeListener(), b = makeListener();
		a.leave();
		session.read = async () => binding;
		player.purgeAtAuthBoundary();
		await playAll(player as never, [ownedRow(b.owner, 'b', true), ownedRow(b.owner, 'c', true)]);
		expect(player.reconcileLibrary([...player.queue.snapshot.tracks], () => true)).toBe(true);
		await press(player as never, [ownedRow(a.owner, 'a', true)]);
		await press(player as never, [ownedRow(a.owner, 'c', true)]);
		expect(queued()).toEqual(['b', 'c']);
		expect(player.queue.snapshot.currentIndex).toBe(0);
		expect(player.moveQueuedTrack(1, 0)).toBe(true);
		expect(player.removeQueuedTrack(0)).toBe(true);
		expect(queued()).toEqual(['b']);
		expect(player.reconcileLibrary([{ id: 'own' }, ...player.queue.snapshot.tracks], () => true)).toBe(true);
		await press(player as never, [ownedRow(b.owner, 'c', true)]);
		expect(queued()).toContain('c');
	});

	describe('when a listener leaves mid-action', () => {
		afterEach(() => vi.useRealTimers());

		it.each(['the hidden list arrives', 'the wait for it runs out'])('Play changes nothing for the next listener when %s, and their own press works', async (ends) => {
			vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
			const { player, queued } = open(), b = createTestListener(), a = makeListener(), list = Promise.withResolvers<void>();
			session.read = async () => binding;
			vi.spyOn(hiddenFor(b.owner), 'load').mockReturnValue(list.promise);
			const pressed = playAll(player as never, [ownedRow(b.owner, 'b', true)]);
			b.leave();
			if (ends === 'the hidden list arrives') list.resolve();
			else await vi.advanceTimersByTimeAsync(2_000);
			await pressed;
			expect(queued()).toEqual([]);
			list.resolve();
			await playAll(player as never, [ownedRow(a.owner, 'a', true)]);
			expect(queued()).toEqual(['a']);
		});

		it.each(actions)('%s waiting on the server changes nothing for the next listener', async (_, press) => {
			const { player, queued } = open(), b = makeListener(), a = makeListener();
			const reply = Promise.withResolvers<string | null>(), asked = Promise.withResolvers<void>();
			session.read = () => { asked.resolve(); return reply.promise; };
			const pressed = press(player as never, [ownedRow(b.owner, 'b', true)]);
			await asked.promise;
			b.leave();
			reply.resolve(binding);
			await pressed;
			expect(queued()).toEqual([]);
			session.read = async () => binding;
			await press(player as never, [ownedRow(a.owner, 'a', true)]);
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
		const { owner } = createTestListener();
		const queue = createQueueController(createQueue([
			{ id: 'now', title: 'Now', artist: '', streamUrl: '' }, { id: 'later', title: 'Later', artist: '', streamUrl: '' }
		]));
		const replaceQueue = vi.fn((_next: { tracks: { id: string }[] }) => true);
		const announceQueue = vi.fn();
		await enqueueNext({ queue, replaceQueue, announceQueue } as never, [ownedRow(owner, 'a', true), ownedRow(owner, 'b', false)]);
		expect(replaceQueue.mock.calls[0]![0].tracks.map((track) => track.id)).toEqual(['now', 'a', 'later']);
		expect(announceQueue).toHaveBeenCalledWith('T a will play next.', true);
	});

	it('says so, and queues nothing, when the song is already playing or next', async () => {
		const { owner } = createTestListener();
		const queue = createQueueController(createQueue([
			{ id: 'a', title: 'A', artist: '', streamUrl: '' }, { id: 'b', title: 'B', artist: '', streamUrl: '' }
		]));
		const replaceQueue = vi.fn(() => true);
		const announceQueue = vi.fn();
		await enqueueNext({ queue, replaceQueue, announceQueue } as never, [ownedRow(owner, 'a', true, 'a'), ownedRow(owner, 'b', true, 'b')]);
		expect(replaceQueue).not.toHaveBeenCalled();
		expect(announceQueue).toHaveBeenCalledWith('Already next in the queue.', true);
	});
});
