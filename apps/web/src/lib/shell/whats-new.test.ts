import { describe, expect, it } from 'vitest';
import { LIBRARY_AUTH_CONTEXT_KEY, type SnapshotStorage } from '../library/cache.js';
import { latestRelease, releaseLine, releaseTime } from '../catalogue/new-releases.js';
import { loadSeenAt, loadSeenReleases, rememberReleases, saveSeenAt, saveSeenReleases, unreadCount, unreadReleases } from './whats-new.js';

const memory = (seed: Record<string, string> = {}): SnapshotStorage => {
	const data = new Map(Object.entries(seed));
	return { getItem: (key) => data.get(key) ?? null, setItem: (key, value) => void data.set(key, value), removeItem: (key) => void data.delete(key) };
};

describe('whats new unread', () => {
	it('counts only requests newer than the last seen time and never before a first visit', () => {
		expect(unreadCount([100, 200, null, 300], 200)).toBe(1);
		expect(unreadCount([100, 200], null)).toBe(0);
		expect(unreadCount([], 5)).toBe(0);
	});

	it('counts releases by id, so an undated release is unread until seen and nothing is before a first visit', () => {
		expect(unreadReleases(['a', 'b', 'c'], ['b'])).toBe(2);
		expect(unreadReleases(['a', 'b'], ['a', 'b'])).toBe(0);
		expect(unreadReleases(['a'], null)).toBe(0);
		expect(unreadReleases([], [])).toBe(0);
	});

	it('remembers shown releases first and drops the oldest past the cap', () => {
		expect(rememberReleases(['old', 'a'], ['a', 'b'])).toEqual(['a', 'b', 'old']);
		expect(rememberReleases(null, ['a'])).toEqual(['a']);
		const many = Array.from({ length: 150 }, (_, i) => String(i));
		expect(rememberReleases(many.slice(10), many.slice(0, 5))).toEqual([...many.slice(0, 5), ...many.slice(10, 105)]);
	});

	it('keeps seen releases per account context and treats missing or damaged storage as a first visit', () => {
		const local = memory();
		const a = memory({ [LIBRARY_AUTH_CONTEXT_KEY]: 'a' });
		const b = memory({ [LIBRARY_AUTH_CONTEXT_KEY]: 'b' });
		expect(loadSeenReleases(a, local)).toBeNull();
		saveSeenReleases(a, ['x', 'y'], local);
		expect(loadSeenReleases(a, local)).toEqual(['x', 'y']);
		expect(loadSeenReleases(b, local)).toBeNull();
		saveSeenReleases(memory(), ['z'], local);
		expect(loadSeenReleases(memory(), local)).toBeNull();
		for (const damaged of ['junk', '{"a":1}', '[1,2]']) {
			local.setItem('nntune.library.whats-new-releases.v1.a', damaged);
			expect(loadSeenReleases(a, local)).toBeNull();
		}
	});

	it('distinguishes unavailable history from a first visit so unread items survive recovery', () => {
		const session = memory({ [LIBRARY_AUTH_CONTEXT_KEY]: 'a' });
		const local = memory();
		saveSeenReleases(session, [], local);
		saveSeenAt(session, 100, local);
		const blocked = { ...local, getItem: () => { throw new DOMException('Blocked', 'SecurityError'); } };

		for (const storage of [blocked, null]) {
			expect(loadSeenReleases(session, storage)).toBeUndefined();
			expect(loadSeenAt(session, storage)).toBeUndefined();
			expect(loadSeenReleases(storage, local)).toBeUndefined();
			expect(loadSeenAt(storage, local)).toBeUndefined();
		}
		expect(unreadReleases(['x'], loadSeenReleases(session, local) ?? null)).toBe(1);
		expect(unreadCount([200], loadSeenAt(session, local) ?? null)).toBe(1);
	});

	it('keeps the seen time per account context and reads nothing without one', () => {
		const local = memory();
		const a = memory({ [LIBRARY_AUTH_CONTEXT_KEY]: 'a' });
		const b = memory({ [LIBRARY_AUTH_CONTEXT_KEY]: 'b' });
		saveSeenAt(a, 1234, local);
		expect(loadSeenAt(a, local)).toBe(1234);
		expect(loadSeenAt(b, local)).toBeNull();
		saveSeenAt(memory(), 9, local);
		expect(loadSeenAt(memory(), local)).toBeNull();
		local.setItem('nntune.library.whats-new-seen.v1.a', 'junk');
		expect(loadSeenAt(a, local)).toBeNull();
	});
});

describe('release dates', () => {
	it('dates a partial release at the start of its period and falls back to the year', () => {
		expect(releaseTime({ release_date: '2026-12-05', year: 2026 })).toBe(Date.UTC(2026, 11, 5));
		expect(releaseTime({ release_date: '2026-12', year: 2026 })).toBe(Date.UTC(2026, 11, 1));
		expect(releaseTime({ release_date: null, year: 2025 })).toBe(Date.UTC(2025, 0, 1));
		expect(releaseTime({ release_date: null, year: null })).toBeNull();
	});

	it('shows the artist and as much of the date as is known', () => {
		const base = { mbid: 'x', title: 'T', type: 'Album', artist_mbid: null, release_mbid: null, art_url: null, available: true };
		expect(releaseLine({ ...base, artist: 'Aurora', year: 2025, release_date: null })).toBe('Aurora · 2025');
		expect(releaseLine({ ...base, artist: null, year: null, release_date: null })).toBe('');
		const december = { ...base, artist: 'Aurora', year: 2026 };
		const date = new Date('2026-12-05T00:00:00Z');
		const month = date.toLocaleDateString(undefined, { month: 'short', year: 'numeric', timeZone: 'UTC' });
		const day = date.toLocaleDateString(undefined, { dateStyle: 'medium', timeZone: 'UTC' });
		expect(releaseLine({ ...december, release_date: '2026-12' })).toBe(`Aurora · ${month}`);
		expect(releaseLine({ ...december, release_date: '2026-12-05' })).toBe(`Aurora · ${day}`);
	});

	it('picks the newest dated album, first listed on a tie', () => {
		expect(latestRelease([{ year: 2020, id: 1 }, { year: null, id: 2 }, { year: 2024, id: 3 }, { year: 2024, id: 4 }])?.id).toBe(3);
		expect(latestRelease([{ year: null }])).toBeNull();
		expect(latestRelease([{ year: 2024, id: 1, reissue: true as const }, { year: 2020, id: 2 }])?.id).toBe(2);
	});
});
