import { afterEach, describe, expect, it, vi } from 'vitest';
import { createTestListener } from '../listener/testing.js';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import { hiddenFor } from '../settings/hidden.svelte.js';
import { preferences } from '../settings/preferences.svelte.js';
import type { CatalogueTrack } from './client.js';
import type { PickedId } from './ids.js';
import { playTracks } from './play.js';
import { readRadio, smartShuffle, startRadio, weave } from './radio.js';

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
		const { owner } = createTestListener({ get: async () => ({ items: [] }) });
		const [blocked, allowed] = owner.ownAll([song('blocked'), song('allowed')]);
		const hiddenStore = hiddenFor(owner);
		vi.spyOn(hiddenStore, 'load').mockResolvedValue();
		vi.spyOn(hiddenStore, 'isBlocked').mockImplementation(({ recordingMbid }) => recordingMbid === blocked.mbid);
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
		const { owner } = createTestListener({
			get: async () => ({ items: [{ ...song(clean), track_id: clean }, { ...song(marked), track_id: marked, explicit: true }] })
		});
		const songs = await readRadio(owner, [{ kind: 'track', mbid: clean }]);
		expect(songs.map((track) => track.mbid)).toEqual([clean, marked].slice(0, kept));
	});
});

describe('a radio that answers after the member chose another song', () => {
	const MBID = '10000000-0000-4000-8000-000000000001';
	const player = () => {
		const playSelected = vi.fn().mockResolvedValue(undefined);
		return { playSelected, player: { queue: createQueueController(createQueue([])), media: { playSelected }, announceQueue: () => {} } as never };
	};

	it.each([
		['radio', (p: never, owner: ReturnType<typeof createTestListener>['owner']) => startRadio(p, [owner.own({ kind: 'track' as const, mbid: MBID })], 'Test')],
		['Smart Shuffle', (p: never, owner: ReturnType<typeof createTestListener>['owner']) => smartShuffle(p, [owner.own(song('own'))])]
	])('drops the %s answer instead of replacing the newer song', async (_name, start) => {
		const reply = Promise.withResolvers<unknown>();
		const { owner } = createTestListener({ get: () => reply.promise });
		vi.spyOn(hiddenFor(owner), 'load').mockResolvedValue();
		const { player: fake, playSelected } = player();
		const started = start(fake, owner);
		const chosen = owner.own(song('chosen'));
		const picked = 'chosen' as PickedId;
		await playTracks(fake, [chosen], chosen, picked);
		reply.resolve({ items: [{ ...song('late'), mbid: MBID }] });
		await started;
		expect(playSelected).toHaveBeenCalledOnce();
		expect(playSelected.mock.calls[0][0].tracks.map((track: { id: string }) => track.id)).toEqual(['chosen']);
	});

	it('still plays when nothing else was chosen meanwhile', async () => {
		const { owner } = createTestListener({ get: async () => ({ items: [{ ...song('x'), mbid: MBID }] }) });
		vi.spyOn(hiddenFor(owner), 'load').mockResolvedValue();
		const { player: fake, playSelected } = player();
		await startRadio(fake, [owner.own({ kind: 'track', mbid: MBID })], 'Test');
		expect(playSelected).toHaveBeenCalledOnce();
	});
});

describe('startRadio', () => {
	afterEach(() => vi.restoreAllMocks());

	it('starts on a song the member has not blocked', async () => {
		const [blocked, allowed] = ['10000000-0000-4000-8000-000000000001', '10000000-0000-4000-8000-000000000002'];
		const items = [blocked, allowed].map((mbid) => ({ ...song(mbid), track_id: mbid }));
		const { owner } = createTestListener({ get: async () => ({ items }) });
		const hiddenStore = hiddenFor(owner);
		vi.spyOn(hiddenStore, 'load').mockResolvedValue();
		vi.spyOn(hiddenStore, 'isBlocked').mockImplementation(({ recordingMbid }) => recordingMbid === blocked);
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const player = { queue: createQueueController(createQueue([])), media: { playSelected }, announceQueue: () => {} };
		await startRadio(player as never, [owner.own({ kind: 'track', mbid: allowed })], 'Test');
		const [base, index] = playSelected.mock.calls[0]!;
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual([blocked, allowed]);
		expect(base.tracks[index].id).toBe(allowed);
	});
});
