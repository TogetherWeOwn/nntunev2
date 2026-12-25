import { afterEach, describe, expect, it, vi } from 'vitest';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import { preferences } from '../settings/preferences.svelte.js';
import { clearToasts, readToasts } from '../shell/toasts.js';
import type { CatalogueTrack } from './client.js';
import { playTracks } from './play.js';
import { ApiClient } from '../api/client.js';
import { enhancePlaylist, readRadio, smartShuffle, startRadio, weave } from './radio.js';

const radioReply = vi.hoisted(() => ({ next: (): Promise<unknown> => Promise.resolve({ items: [] }) }));
const list = vi.hoisted(() => ({ add: vi.fn(async (..._: unknown[]): Promise<string | false> => 'added'), reorderTracks: vi.fn(async (..._: unknown[]) => true), tracksOf: (): string[] => [] }));
vi.mock('../library/member-playlists.svelte.js', () => ({
	memberPlaylists: { client: async () => ({ get: () => radioReply.next() }), add: list.add, reorderTracks: list.reorderTracks, tracksOf: () => list.tracksOf(),
		entriesOf: () => list.tracksOf()?.map((id) => ({ id })) }
}));

const song = (mbid: string): CatalogueTrack => ({
	mbid, title: mbid, artist: null, artist_mbid: null, release_mbid: null, release: null, year: null, duration_ms: null,
	medium_no: null, track_no: null, art_url: null, available: true
});

describe('weave', () => {
	it('keeps every song once and puts a new suggestion after every third', () => {
		const own = ['a', 'b', 'c', 'd', 'e', 'f', 'g'].map(song);
		const mixed = weave(own, ['a', 'x', 'y'].map(song)).map((s) => s.mbid);
		expect(mixed).toHaveLength(9);
		expect(new Set(mixed).size).toBe(9);
		expect(mixed.filter((mbid) => 'xy'.includes(mbid))).toHaveLength(2);
		expect(['x', 'y'].map((mbid) => mixed.indexOf(mbid) % 4)).toEqual([3, 3]);
	});
});

describe('smartShuffle', () => {
	afterEach(() => vi.restoreAllMocks());

	it('starts on a song the member has not blocked, as plain Shuffle does', async () => {
		const [blocked, allowed] = [song('blocked'), song('allowed')];
		vi.spyOn(hidden, 'isBlocked').mockImplementation(({ recordingMbid }) => recordingMbid === blocked.mbid);
		vi.spyOn(Math, 'random').mockReturnValue(0.75);
		const playSelected = vi.fn().mockResolvedValue(undefined);
		await smartShuffle({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, [blocked, allowed]);
		const [base, index] = playSelected.mock.calls[0];
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['blocked', 'allowed']);
		expect(base.tracks[index].id).toBe('allowed');
	});
});

describe('readRadio', () => {
	afterEach(() => preferences.set({ explicit: true }));

	it.each([[true, 2], [false, 1]])('with Allow explicit content %s keeps %i of a marked and a clean song', async (allow, kept) => {
		const [clean, marked] = ['10000000-0000-4000-8000-000000000001', '10000000-0000-4000-8000-000000000002'];
		preferences.set({ explicit: allow });
		radioReply.next = () => Promise.resolve({ items: [{ ...song(clean), track_id: clean }, { ...song(marked), track_id: marked, explicit: true }] });
		const songs = await readRadio([{ kind: 'track', mbid: clean }]);
		expect(songs.map((track) => track.mbid)).toEqual([clean, marked].slice(0, kept));
	});
});

it('Enhance adds each song as the edition and copy the radio offered', async () => {
	const id = (n: number) => `10000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
	list.tracksOf = () => [id(1), id(2)];
	const offered = { ...song(id(3)), track_id: id(30), release_mbid: id(300), medium_no: 2, track_no: 4 };
	radioReply.next = () => Promise.resolve({ items: [offered, song(id(1)), song(id(4))] });
	list.add.mockImplementationOnce(async () => {
		list.tracksOf = () => [id(1), id(2), id(3), id(4)];
		return 'added';
	});
	await enhancePlaylist('p', { isCurrent: () => true } as never);
	expect(list.add.mock.calls).toEqual([['p', [
		{ track_mbid: id(3), track_id: id(30), release_mbid: id(300), place: { medium_no: 2, track_no: 4 } }, { track_mbid: id(4) }
	]]]);
	expect(list.reorderTracks.mock.calls).toEqual([['p', [id(1), id(2), id(3), id(4)]]]);
});

it('Enhance pressed again before it is done adds one batch, and a later press adds another', async () => {
	const songs = (from: number) => ({ items: [song(`10000000-0000-4000-8000-0000000000${from}1`), song(`10000000-0000-4000-8000-0000000000${from}2`)] });
	list.add.mockClear();
	list.tracksOf = () => ['10000000-0000-4000-8000-000000000001'];
	radioReply.next = () => Promise.resolve(songs(1));
	let answer = (_: string | false) => {};
	list.add.mockImplementationOnce(() => new Promise<string | false>((done) => (answer = done)));
	const session = { isCurrent: () => true } as never;
	const first = enhancePlaylist('p', session);
	await vi.waitFor(() => expect(list.add).toHaveBeenCalledTimes(1));
	await enhancePlaylist('p', session);
	expect(list.add).toHaveBeenCalledTimes(1);
	await enhancePlaylist('q', session);
	expect(list.add).toHaveBeenCalledTimes(2);
	answer('added');
	await first;
	await enhancePlaylist('p', session);
	expect(list.add).toHaveBeenCalledTimes(3);
});

it('Enhance of an account that has gone does not hold back the next one', async () => {
	list.add.mockClear();
	list.tracksOf = () => ['10000000-0000-4000-8000-000000000001'];
	radioReply.next = () => Promise.resolve({ items: [song('10000000-0000-4000-8000-000000000011')] });
	let answer = (_: string | false) => {}, here = true;
	list.add.mockImplementationOnce(() => new Promise<string | false>((done) => (answer = done)));
	const first = enhancePlaylist('p', { isCurrent: () => here } as never);
	await vi.waitFor(() => expect(list.add).toHaveBeenCalledTimes(1));
	here = false;
	const next = { isCurrent: () => true } as never;
	let second = (_: string | false) => {};
	list.add.mockImplementationOnce(() => new Promise<string | false>((done) => (second = done)));
	const theirs = enhancePlaylist('p', next);
	await vi.waitFor(() => expect(list.add).toHaveBeenCalledTimes(2));
	answer(false);
	await first;
	await enhancePlaylist('p', next);
	expect(list.add, 'the end of the first one does not let a third in').toHaveBeenCalledTimes(2);
	second('added');
	await theirs;
});

it('Enhance does not say that it mixed in the songs when their order was not saved', async () => {
	clearToasts();
	list.tracksOf = () => ['10000000-0000-4000-8000-000000000001'];
	radioReply.next = () => Promise.resolve({ items: [song('10000000-0000-4000-8000-000000000011')] });
	list.reorderTracks.mockResolvedValueOnce(false);
	await enhancePlaylist('p', { isCurrent: () => true } as never);
	expect(readToasts().map(({ message, action }) => [message, action?.label])).toEqual([['Added 1 song.', 'Undo']]);
});

describe('a radio that answers after the member chose another song', () => {
	const MBID = '10000000-0000-4000-8000-000000000001';
	const player = () => {
		const playSelected = vi.fn().mockResolvedValue(undefined);
		return { playSelected, player: { queue: createQueueController(createQueue([])), media: { playSelected }, announceQueue: () => {} } as never };
	};
	const late = () => {
		const reply = Promise.withResolvers<unknown>();
		radioReply.next = () => reply.promise;
		return reply;
	};

	it.each([
		['radio', (p: never) => startRadio(p, [{ kind: 'track', mbid: MBID }], 'Test')],
		['Smart Shuffle', (p: never) => smartShuffle(p, [song('own')])]
	])('drops the %s answer instead of replacing the newer song', async (_name, start) => {
		const { player: fake, playSelected } = player();
		const reply = late();
		const started = start(fake);
		await playTracks(fake, [song('chosen')], song('chosen'));
		reply.resolve({ items: [{ ...song('late'), mbid: MBID }] });
		await started;
		expect(playSelected).toHaveBeenCalledOnce();
		expect(playSelected.mock.calls[0][0].tracks.map((track: { id: string }) => track.id)).toEqual(['chosen']);
	});

	it('drops the radio answer once the listener who asked has gone', async () => {
		const { player: fake, playSelected } = player();
		const reply = late();
		const get = vi.spyOn(ApiClient.prototype, 'get').mockImplementation(() => reply.promise as never);
		let current = true;
		const asker = { signal: new AbortController().signal, isCurrent: () => current, run: async (work: () => unknown) => work() } as never;
		const started = startRadio(fake, [{ kind: 'track', mbid: MBID }], 'Test', asker);
		await vi.waitFor(() => expect(get).toHaveBeenCalledOnce());
		current = false;
		reply.resolve({ items: [{ ...song('late'), mbid: MBID }] });
		await started;
		expect(playSelected).not.toHaveBeenCalled();
		get.mockRestore();
	});

	it('still plays when nothing else was chosen meanwhile', async () => {
		const { player: fake, playSelected } = player();
		radioReply.next = () => Promise.resolve({ items: [{ ...song('x'), mbid: MBID }] });
		await startRadio(fake, [{ kind: 'track', mbid: MBID }], 'Test');
		expect(playSelected).toHaveBeenCalledOnce();
	});
});

describe('startRadio', () => {
	afterEach(() => vi.restoreAllMocks());

	it('starts on a song the member has not blocked', async () => {
		const [blocked, allowed] = ['10000000-0000-4000-8000-000000000001', '10000000-0000-4000-8000-000000000002'];
		const items = [blocked, allowed].map((mbid) => ({ ...song(mbid), track_id: mbid }));
		radioReply.next = () => Promise.resolve({ items });
		vi.spyOn(hidden, 'isBlocked').mockImplementation(({ recordingMbid }) => recordingMbid === blocked);
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const player = { queue: createQueueController(createQueue([])), media: { playSelected }, announceQueue: () => {} };
		await startRadio(player as never, [{ kind: 'track', mbid: allowed }], 'Test');
		const [base, index] = playSelected.mock.calls[0]!;
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual([blocked, allowed]);
		expect(base.tracks[index].id).toBe(allowed);
	});
});
