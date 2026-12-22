import { describe, expect, it } from 'vitest';
import { autoplaySeeds } from './autoplay.js';
import type { QueueState, Track } from './queue.js';

const song = (id: string, recordingMbid = `mbid-${id}`): Track => ({ id, title: id, artist: '', streamUrl: '', recordingMbid });
const at = (index: number, tracks: Track[]): QueueState => ({ tracks, currentIndex: index });
const none = () => false;

describe('autoplaySeeds', () => {
	const queue = at(2, ['a', 'b', 'c'].map((id) => song(id)));

	it('asks for a radio only on the last song while playing', () => {
		expect(autoplaySeeds(queue, 'playing', 'off', none)).toEqual({ key: 'c', mbids: ['mbid-a', 'mbid-b', 'mbid-c'] });
		expect(autoplaySeeds(at(1, queue.tracks), 'playing', 'off', none)).toBeNull();
		expect(autoplaySeeds(queue, 'paused', 'off', none)).toBeNull();
		expect(autoplaySeeds(queue, 'playing', 'queue', none)).toBeNull();
	});

	it('seeds from the last five songs, leaving out blocked ones and songs with no recording', () => {
		const long = at(7, [...'abcdefgh'].map((id) => song(id, id === 'g' ? '' : undefined)));
		expect(autoplaySeeds(long, 'starting', 'off', (track) => track.id === 'h')?.mbids).toEqual(['mbid-b', 'mbid-c', 'mbid-d', 'mbid-e', 'mbid-f']);
	});
});
