import { afterEach, describe, expect, it, vi } from 'vitest';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import { preferences } from '../settings/preferences.svelte.js';
import type { CatalogueTrack } from './client.js';
import type { PickedId } from './ids.js';
import { claimPlay } from '../latest.js';
import { clearToasts, readToasts } from '../shell/toasts.js';
import { playTracks } from './play.js';
import { ApiClient } from '../api/client.js';
import { readRadio, smartShuffle, startRadio, weave } from './radio.js';

const radioReply = vi.hoisted(() => ({ next: (): Promise<unknown> => Promise.resolve({ items: [] }) }));
vi.mock('../library/member-playlists.svelte.js', () => ({
	memberPlaylists: { client: async () => ({ get: () => radioReply.next() }) }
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
		vi.spyOn(hidden, 'known').mockResolvedValue(true);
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
		const picked = 'chosen' as PickedId;
		await playTracks(fake, [song('chosen')], song('chosen'), picked);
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

	it.each([
		['radio', (p: never) => startRadio(p, [{ kind: 'track', mbid: MBID }], 'Test')],
		['Smart Shuffle', (p: never) => smartShuffle(p, [song('own'), song('two')])]
	])('says nothing about a %s that fails after a newer control', async (_name, start) => {
		const { player: fake, playSelected } = player();
		const reply = late();
		const started = start(fake);
		claimPlay();
		reply.reject(new Error('synthetic'));
		await started;
		expect(playSelected).not.toHaveBeenCalled();
		expect(readToasts()).toEqual([]);
		clearToasts();
	});

	it('does not start for a press that a control overtook while the code loaded', async () => {
		const { player: fake, playSelected } = player();
		const read = vi.fn(() => Promise.resolve({ items: [{ ...song('x'), mbid: MBID }] }));
		radioReply.next = read;
		const pressed = claimPlay();
		claimPlay();
		await startRadio(fake, [{ kind: 'track', mbid: MBID }], 'Test', undefined, undefined, pressed);
		expect(read).not.toHaveBeenCalled();
		expect(playSelected).not.toHaveBeenCalled();
	});

	it('still plays when nothing else was chosen meanwhile', async () => {
		vi.spyOn(hidden, 'known').mockResolvedValue(true);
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
		vi.spyOn(hidden, 'known').mockResolvedValue(true);
		vi.spyOn(hidden, 'isBlocked').mockImplementation(({ recordingMbid }) => recordingMbid === blocked);
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const player = { queue: createQueueController(createQueue([])), media: { playSelected }, announceQueue: () => {} };
		await startRadio(player as never, [{ kind: 'track', mbid: allowed }], 'Test');
		const [base, index] = playSelected.mock.calls[0]!;
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual([blocked, allowed]);
		expect(base.tracks[index].id).toBe(allowed);
	});
});
