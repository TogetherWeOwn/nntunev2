import { afterEach, describe, expect, it, vi } from 'vitest';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import { hidden } from '../settings/hidden.svelte.js';
import type { CatalogueTrack } from './client.js';
import { smartShuffle, weave } from './radio.js';

vi.mock('../library/member-playlists.svelte.js', () => ({
	memberPlaylists: { client: async () => ({ get: async () => ({ items: [] }) }) }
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
