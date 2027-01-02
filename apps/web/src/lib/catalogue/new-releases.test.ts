import { describe, expect, it } from 'vitest';
import type { ListenerOwner } from '../listener/ownership.js';
import { readReleaseShelf } from './new-releases.js';

const mbid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const row = (n: number, available = false) => ({ mbid: mbid(n), title: `Release ${n}`, artist: 'Artist', artist_mbid: mbid(900), year: 2026, type: 'Album', available });
const from = (n: number, count: number) => Array.from({ length: count }, (_, i) => row(n + i));

function shelf(pages: Record<string, unknown>, artists: string[], playableOnly: boolean) {
	const client = { get: async (path: string) => {
		const query = new URL(path, 'https://example.test').searchParams;
		const page = pages[query.get('cursor') ?? (query.has('artists') ? 'followed' : 'first')];
		if (!page) throw new Error('down');
		return page;
	} } ;
	return readReleaseShelf({ api: client } as unknown as ListenerOwner, artists, playableOnly, new AbortController().signal).then((found) => found.map((release) => release.mbid));
}

describe('Home new releases', () => {
	it('leads with the followed artists, once each', async () => {
		const pages = { first: { items: from(1, 12), next_cursor: 'b' }, followed: { items: [row(40, true), row(3)], next_cursor: null } };
		expect((await shelf(pages, [mbid(900)], false)).slice(0, 4)).toEqual([40, 3, 1, 2].map(mbid));
		expect(await shelf(pages, [mbid(900)], false)).toHaveLength(12);
		expect(await shelf(pages, [], false)).toEqual(from(1, 12).map((release) => release.mbid));
	});

	it('reads past a page with nothing playable when missing music is hidden', async () => {
		const pages = { first: { items: from(1, 12), next_cursor: 'b' }, b: { items: [row(20), row(21, true)], next_cursor: null } };
		expect(await shelf(pages, [], true)).toEqual([mbid(21)]);
	});

	it('reads past a followed page with nothing playable, and still leads with it', async () => {
		const followed = { items: from(1, 60), next_cursor: 'f2' };
		const first = { items: [row(500, true), row(61, true)], next_cursor: null };
		expect(await shelf({ first, followed, f2: { items: [row(61, true)], next_cursor: null } }, [mbid(900)], true)).toEqual([61, 500].map(mbid));
		expect(await shelf({ first, followed, f2: { items: [row(61, true)], next_cursor: null } }, [mbid(900)], false)).toEqual(from(1, 12).map((release) => release.mbid));
	});

	it('stops after three followed pages with nothing playable', async () => {
		const pages = { first: { items: [row(500, true)], next_cursor: null }, followed: { items: from(1, 2), next_cursor: 'f2' }, f2: { items: from(3, 2), next_cursor: 'f3' }, f3: { items: from(5, 2), next_cursor: 'f4' }, f4: { items: [row(7, true)], next_cursor: null } };
		expect(await shelf(pages, [mbid(900)], true)).toEqual([mbid(500)]);
	});

	it('keeps the rest when one read fails', async () => {
		expect(await shelf({ first: { items: from(1, 2), next_cursor: null } }, [mbid(900)], false)).toHaveLength(2);
		expect(await shelf({ followed: { items: [row(40)], next_cursor: null } }, [mbid(900)], false)).toEqual([mbid(40)]);
	});
});
