import { expect, it, vi } from 'vitest';
import { createTestListener } from '../listener/testing.js';
import { createQueueController } from '../player/queueController.js';
import { createQueue } from '../player/queue.js';
import { playTracks } from '../catalogue/play.js';
import type { PickedId } from '../catalogue/ids.js';
import { positionTrack, unavailable } from './playlist-rows.js';

vi.mock('./session-verification.js', () => ({ readSessionBinding: async () => null }));

it('starts at index 2 when the second A in A B A C is picked', async () => {
	const { owner } = createTestListener();
	const cached = (id: string) => owner.own({ ...unavailable(id), available: true });
	const a = cached('a');
	const entries = [a, cached('b'), a, cached('c')].map((track) => positionTrack(owner, track));
	const byKey = new Map(entries.map((track, i) => [i, track]));
	const playSelected = vi.fn().mockResolvedValue(undefined);
	const queue = createQueueController(createQueue([]));
	await playTracks({ queue, media: { playSelected } } as never, entries, byKey.get(2), 'a' as PickedId);
	expect(playSelected.mock.calls[0]?.[1]).toBe(2);
});
