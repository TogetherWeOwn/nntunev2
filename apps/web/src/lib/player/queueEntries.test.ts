import { expect, test } from 'vitest';
import { appendTracks, insertTracksNext, moveTrack, removeTrack, shuffleUpcoming, type QueueState, type Track } from './queue.js';
import { initial, setup } from './fixtures/browserPlayback.js';

const song = (id: string, title = id): Track => ({ ...initial.tracks[0]!, id: id as Track['id'], title });
const [other, second, third, fresh] = ['second', 'third', 'fourth', 'fifth'].map((id) => song(id)) as [Track, Track, Track, Track];
const ids = ({ tracks }: QueueState) => tracks.map(({ id }) => id);

// The same edits also go to a list in which each copy has a title of its own. That list says where each entry really went.
test.each([['one object', true], ['an object each', false]])('no edit takes one copy of a song for another (%s for both copies)', (_, shared) => {
	let seed = 11, followed = 0;
	const below = (n: number) => Math.floor((seed = (seed * 48271) % 2147483647) / 2147483647 * n);
	const copies = [song('first', 'copy 1'), song('first', 'copy 2')] as const;
	for (let round = 0; round < 300; round++) {
		const { player, queue } = setup();
		queue.adoptCatalogueTracks([second, third, fresh].map(({ id }) => id));
		let truth: QueueState = { tracks: [other, copies[0], second, copies[1], third], currentIndex: below(5) };
		player.replaceQueue({ ...truth, tracks: shared ? truth.tracks.map((track) => track === copies[1] ? copies[0] : track) : truth.tracks });
		let names = truth.tracks.map(({ id, title }, at) => ({ id, title, name: queue.entry({ ...queue.snapshot, currentIndex: at }) }));
		for (let step = 0; step < 4 && truth.tracks.length > 2; step++) {
			const kind = below(6), from = below(truth.tracks.length), to = below(truth.tracks.length), samples = [below(100), below(100), below(100), below(100)];
			const edit = (state: QueueState) => {
				let at = 0;
				return kind === 0 ? moveTrack(state, from, to) : kind === 1 ? removeTrack(state, from)
					: kind === 2 ? shuffleUpcoming(state, () => samples[at++ % 4]! / 100) : kind === 3 ? appendTracks(state, [fresh])
					: insertTracksNext(state, [kind === 4 ? song('first', 'copy 3') : [second, third, fresh][to % 3]!]);
			};
			const edited = edit(truth), before = ids(truth);
			if (kind === 0) player.moveQueuedTrack(from, to);
			else if (kind === 1) player.removeQueuedTrack(from);
			else player.replaceQueue(edit(queue.snapshot));
			expect(ids(queue.snapshot)).toEqual(ids(edited));
			// If one object that is there twice changes places with itself, the list is the same as before and nothing has moved.
			if (!shared || kind < 2 || ids(edited).join() !== before.join()) truth = edited;
			// A name that ends stays ended, also when the song is added again.
			names = names.filter(({ id, title, name }) => {
				const at = truth.tracks.findIndex((track) => track.title === title), found = queue.withEntry(name)?.currentIndex;
				if (found !== undefined || id !== copies[0].id) expect(found ?? -1).toBe(at);
				if (found !== undefined) followed++;
				return found !== undefined;
			});
		}
	}
	expect(followed).toBeGreaterThan(1000);
});
