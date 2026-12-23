import { expect, it } from 'vitest';
import { LIBRARY_AUTH_CONTEXT_KEY } from '../library/cache.js';
import { createLibraryQueuePersistence } from './libraryQueuePersistence.js';
import { selectTrack, type QueueState, type Track } from './queue.js';

const track = (id: string, extra: Partial<Track> = {}): Track => ({ id, title: `Song ${id}`, artist: 'Fixture Band', streamUrl: '', ...extra });
const queue = (tracks: Track[], at: number): QueueState => selectTrack({ tracks, currentIndex: 0 }, at);

function tab() {
	const values = new Map([[LIBRARY_AUTH_CONTEXT_KEY, 'context']]);
	const storage = {
		getItem: (key: string) => values.get(key) ?? null,
		setItem: (key: string, value: string) => void values.set(key, value),
		removeItem: (key: string) => void values.delete(key)
	};
	const empty = queue([], 0);
	return {
		values,
		/** Loads the page again: Library lists `listed` and nothing is queued yet. */
		reload(listed: Track[]) {
			const persistence = createLibraryQueuePersistence();
			return { ...persistence, restored: persistence.restore(storage, empty, listed), refresh: (live: QueueState, now: Track[]) => persistence.restore(storage, live, now) };
		}
	};
}

it('restores a long queue of songs Library does not list, with the selected edition and its details', () => {
	const page = tab();
	const edition = track('edition', { recordingMbid: 'recording', album: 'Evening Edition', suggestion: 'autoplay' });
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

it('never saves a stream URL', () => {
	const page = tab();
	page.reload([]).save(queue([track('song', { streamUrl: '/v1/plays/media/secret' })], 0));
	expect([...page.values.values()].join()).not.toContain('secret');
	expect(page.reload([]).restored?.tracks[0]?.streamUrl).toBe('');
});
