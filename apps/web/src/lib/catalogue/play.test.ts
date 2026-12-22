import { describe, expect, it, vi } from 'vitest';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import type { CatalogueTrack } from './client.js';
import { enqueueNext, enqueueTracks, playId, playTracks } from './play.js';
import { catalogueRow, libraryItemRow, libraryItemTrack, unknownPlayRow } from './track-rows.js';

const session = vi.hoisted(() => ({ read: (): Promise<string | null> => Promise.resolve(null) }));
vi.mock('../library/session-verification.js', () => ({ readSessionBinding: () => session.read() }));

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

describe('a listener who leaves while the player reads their session', () => {
	it.each([
		['Play', (p: never, asker: never) => playTracks(p, [row('a', true)], 0, undefined, asker)],
		['Add to queue', (p: never, asker: never) => enqueueTracks(p, [row('a', true)], undefined, asker)],
		['Play next', (p: never, asker: never) => enqueueNext(p, [row('a', true)], asker)]
	])('%s changes nothing, and still works for one who stays', async (_name, press) => {
		for (const stays of [false, true]) {
			const queue = createQueueController(createQueue([]));
			const changed = vi.fn(() => true);
			const reply = Promise.withResolvers<string | null>();
			session.read = () => reply.promise;
			let current = true;
			const asker = { signal: new AbortController().signal, isCurrent: () => current };
			const player = { needsBrowserSession: true, bindBrowserPlayback() {}, queue, replaceQueue: changed, media: { playSelected: changed }, announceQueue() {} };
			const pressed = press(player as never, asker as never);
			current = stays;
			reply.resolve('binding');
			await pressed;
			expect(changed).toHaveBeenCalledTimes(stays ? 1 : 0);
			expect(queue.hasLibraryTrack('a')).toBe(stays);
		}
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
