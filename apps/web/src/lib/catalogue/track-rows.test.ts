import { afterEach, describe, expect, it, vi } from 'vitest';
import type { LibraryItem } from '../library/cache.js';
import { createTestListener } from '../listener/testing.js';
import { createQueue } from '../player/queue.js';
import { createQueueController } from '../player/queueController.js';
import { hiddenFor } from '../settings/hidden.svelte.js';
import type { PickedId } from './ids.js';
import { playAll, playTracks } from './play.js';
import { libraryItemRow, libraryItemTrack } from './track-rows.js';

const recording = '11111111-1111-4111-8111-111111111111', artist = '22222222-2222-4222-8222-222222222222';
const byRecording = { id: recording, title: 'First', artist_mbid: artist, recording_mbids: [recording] };
const byLibraryId = { id: 'library-track-1', title: 'First', artist_mbid: null, recording_mbids: [recording] };
const next = { id: '33333333-3333-4333-8333-333333333333', title: 'Next' };

async function starts(first: LibraryItem, hide?: string, pick = false): Promise<string> {
	const { owner } = createTestListener();
	const hiddenStore = hiddenFor(owner);
	vi.spyOn(hiddenStore, 'load').mockResolvedValue();
	vi.spyOn(hiddenStore, 'isBlocked').mockImplementation(({ recordingMbid, artistMbid }) => !!hide && [recordingMbid, artistMbid].includes(hide));
	const playSelected = vi.fn().mockResolvedValue(undefined);
	const player = { queue: createQueueController(createQueue([])), media: { playSelected } } as never;
	const tracks = owner.ownAll([first, next]).map((item) => libraryItemTrack(item));
	const picked = first.id as PickedId;
	await (pick ? playTracks(player, tracks, tracks[0], picked) : playAll(player, tracks));
	const [queue, index] = playSelected.mock.calls[0]!;
	return queue.tracks[index].id;
}

describe('#3318: Play on Recently played started a hidden song', () => {
	afterEach(() => vi.restoreAllMocks());

	it.each([
		['by a hidden artist', byRecording, artist],
		['listed by its recording', byRecording, recording],
		['listed by a library id', byLibraryId, recording]
	])('skips a hidden song %s, unless the member picks it', async (_, item, hide) => {
		expect(await starts(item, hide)).toBe(next.id);
		expect(await starts(item, hide, true)).toBe(item.id);
		expect(await starts(item)).toBe(item.id);
	});

	it('names the recording, and none when the API does not say which', () => {
		const other = next.id;
		expect(libraryItemRow(byLibraryId)).toMatchObject({ id: 'library-track-1', recordingMbid: recording });
		expect(libraryItemRow({ id: other, recording_mbids: [recording, other] }).recordingMbid).toBe(other);
		for (const recording_mbids of [[], [recording, other]]) expect(libraryItemRow({ id: 'library-track-1', recording_mbids }).recordingMbid).toBeUndefined();
	});
});
