import { describe, expect, it, vi } from 'vitest';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import type { CatalogueTrack } from './client.js';
import { enqueueNext, playTracks } from './play.js';

const row = (mbid: string, available: boolean, track_id?: string): CatalogueTrack => ({
	mbid, title: `T ${mbid}`, artist: 'A', artist_mbid: null, release_mbid: null, release: 'R', year: null, duration_ms: null,
	medium_no: null, track_no: null, art_url: null, available, ...(track_id && { track_id })
});

describe('playTracks', () => {
	it('queues only available tracks and starts the chosen one', async () => {
		const queue = createQueueController(createQueue([{ id: 'old', title: 'Old', artist: '', streamUrl: '' }]));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		const player = { queue, media: { playSelected } } as never;
		await playTracks(player, [row('a', true), row('b', false), row('c', true)], 2);
		const [base, index] = playSelected.mock.calls[0];
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['old', 'a', 'c']);
		expect(index).toBe(2);
		expect(queue.hasLibraryTrack('c')).toBe(true);
	});

	it('queues and plays the published track id when the API gives one', async () => {
		const queue = createQueueController(createQueue([]));
		const playSelected = vi.fn().mockResolvedValue(undefined);
		await playTracks({ queue, media: { playSelected } } as never, [row('a', true, 'track-a'), row('b', true)], 0);
		const [base, index] = playSelected.mock.calls[0];
		expect(base.tracks.map((track: { id: string }) => track.id)).toEqual(['track-a', 'b']);
		expect(index).toBe(0);
		expect(queue.hasLibraryTrack('track-a')).toBe(true);
	});

	it('ignores an unavailable start row', async () => {
		const playSelected = vi.fn();
		await playTracks({ queue: createQueueController(createQueue([])), media: { playSelected } } as never, [row('a', false)], 0);
		expect(playSelected).not.toHaveBeenCalled();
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
