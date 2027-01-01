import { expect, it } from 'vitest';
import { LIBRARY_AUTH_CONTEXT_KEY } from '../library/cache.js';
import { createLibraryQueuePersistence } from './libraryQueuePersistence.js';
import { insertTracksNext, selectTrack, type QueueState, type Track } from './queue.js';

const recording = '10000000-0000-4000-8000-000000000001', artist = '20000000-0000-4000-8000-000000000001', other = '30000000-0000-4000-8000-000000000001';
const track = (id: string, extra: Partial<Track> = {}): Track => ({ id, title: `Song ${id}`, artist: 'Fixture Band', streamUrl: '', ...extra });
const queue = (tracks: Track[], at: number): QueueState => selectTrack({ tracks, currentIndex: 0 }, at);

function tab() {
	const values = new Map([[LIBRARY_AUTH_CONTEXT_KEY, 'context']]);
	let failWrites = false;
	const storage = {
		getItem: (key: string) => values.get(key) ?? null,
		setItem: (key: string, value: string) => {
			if (failWrites) throw new DOMException('Storage is full', 'QuotaExceededError');
			values.set(key, value);
		},
		removeItem: (key: string) => void values.delete(key)
	};
	const empty = queue([], 0);
	return {
		values,
		set failWrites(fail: boolean) { failWrites = fail; },
		/** Loads the page again: Library lists `listed` and nothing is queued yet. */
		reload(listed: Track[]) {
			const persistence = createLibraryQueuePersistence();
			return { ...persistence, restored: persistence.restore(storage, empty, () => listed), refresh: (live: QueueState, now: Track[]) => persistence.restore(storage, live, () => now) };
		}
	};
}

it('restores a long queue of songs Library does not list, with the selected edition and its details', () => {
	const page = tab();
	const edition = track('edition', { recordingMbid: recording, artistMbid: artist, artistName: 'Lead Artist', album: 'Evening Edition', suggestion: 'autoplay' });
	const songs = [track('listed'), ...Array.from({ length: 500 }, (_, i) => track(crypto.randomUUID(), { album: `Album ${i}` })), edition];
	page.reload([track('listed')]).save(queue(songs, 501));
	expect(page.reload([track('listed')]).restored).toEqual(queue(songs, 501));
});

it('keeps a queued song that leaves Library before the reload', () => {
	const page = tab();
	const live = queue([track('stays'), track('leaves')], 1);
	const library = page.reload([track('stays'), track('leaves')]);
	library.save(live);
	library.refresh(live, [track('stays')]);
	expect(page.reload([track('stays')]).restored).toEqual(live);
});

it('uses the details Library lists now over the saved ones', () => {
	const page = tab();
	page.reload([]).save(queue([track('song', { title: 'Old title' })], 0));
	expect(page.reload([track('song', { title: 'New title' })]).restored?.tracks[0]?.title).toBe('New title');
});

it.each([
	['its play id as the recording', { recordingMbid: 'song' }, { recordingMbid: recording, artistMbid: artist, artistName: 'Lead Artist' }],
	['its own artist', { artistMbid: other }, { recordingMbid: recording, artistMbid: other }],
	['its own recording', { recordingMbid: other }, { recordingMbid: other, artistMbid: artist, artistName: 'Lead Artist' }]
])('keeps the recording and artist Play Next filled in for a song Library lists with %s', (_, row, identity) => {
	const page = tab();
	const library = (title: string) => [track('current'), track('waiting'), track('song', { title, ...row })];
	page.reload(library('Old title')).save(insertTracksNext(queue(library('Old title'), 0),
		[track('song', { title: 'Album title', recordingMbid: recording, artistMbid: artist, artistName: 'Lead Artist' })]));
	const expected = queue([track('current'), track('song', { title: 'New title', ...identity }), track('waiting')], 0);
	for (let reloads = 0; reloads < 3; reloads++) {
		const { restored, save } = page.reload(library('New title'));
		expect(restored).toEqual(expected);
		save(restored!);
	}
});

it.each([
	['numbers', { recordingMbid: 7, artistMbid: 7, artistName: 7 }],
	['lists', { recordingMbid: [recording], artistMbid: [artist], artistName: ['Lead Artist'] }],
	['text that is not an id', { recordingMbid: 'junk', artistMbid: 'junk' }]
])('ignores a saved recording and artist that are %s', (_, damaged) => {
	const page = tab();
	page.reload([]).save(queue([track(recording), track('unlisted', { recordingMbid: other, artistMbid: artist })], 0));
	const [key, raw] = [...page.values].at(-1)!;
	// Exercise a saved track without the separate, validated queue identity.
	const { identities: _identities, ...saved } = JSON.parse(raw);
	page.values.set(key, JSON.stringify({ ...saved, tracks: saved.tracks.map((song: Track) => ({ ...song, ...damaged })) }));
	const { restored } = page.reload([track(recording)]);
	expect(restored).toEqual(queue([track(recording), track('unlisted')], 0));
});

it('never saves a stream URL', () => {
	const page = tab();
	page.reload([]).save(queue([track('song', { streamUrl: '/v1/plays/media/secret' })], 0));
	expect([...page.values.values()].join()).not.toContain('secret');
	expect(page.reload([]).restored?.tracks[0]?.streamUrl).toBe('');
});

it('keeps the previous queue if a write exceeds the storage quota and can retry the write', () => {
	const page = tab();
	const previous = queue([track('first')], 0);
	const edited = queue([track('first'), track('second')], 1);
	const library = page.reload([]);
	library.save(previous);
	page.failWrites = true;
	library.save(edited);
	expect(page.reload([]).restored).toEqual(previous);
	page.failWrites = false;
	library.save(edited);
	expect(page.reload([]).restored).toEqual(edited);
});
