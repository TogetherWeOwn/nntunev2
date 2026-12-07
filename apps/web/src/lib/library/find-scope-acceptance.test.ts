import { describe, expect, it } from 'vitest';

import type { LibraryItem } from './cache.js';
type FilterFn = (
	items: readonly LibraryItem[],
	query: unknown,
	scope?: unknown
) => LibraryItem[];

async function loadFilter(): Promise<FilterFn | undefined> {
	try {
		const created = await import('./filter.js');
		const fn = (created as Record<string, unknown>)['filterLibraryItems'];
		if (typeof fn === 'function') return fn as FilterFn;
	} catch {
		// Missing module: fall through to the missing-behavior assertion.
	}
	return undefined;
}

const MISSING =
	'missing behavior: extend filterLibraryItems(items, query, scope?) in ' +
	'apps/web/src/lib/library/filter.ts with scope tokens both/title/artist ' +
	'(invalid scope resolves to both) — contract header of ' +
	'apps/web/src/lib/library/find-scope-acceptance.test.ts';

async function requireFilter(): Promise<FilterFn> {
	const fn = await loadFilter();
	expect(fn, MISSING).toBeDefined();
	return fn as FilterFn;
}

const ids = (items: readonly LibraryItem[]) => items.map((item) => item.id);

// 'harbor' lives in a different field on each row: a has it in the title
// only, b in the artist only, c in both, d in neither.
const COLLISIONS: LibraryItem[] = [
	{ id: 'fs-a', title: 'Harbor Song', artist: 'Echo' },
	{ id: 'fs-b', title: 'Morning Song', artist: 'Harbor Lights' },
	{ id: 'fs-c', title: 'Harbor Lights', artist: 'Harbor' },
	{ id: 'fs-d', title: 'Unrelated Tune', artist: 'Nobody' }
];

describe('find scope: pure matching', () => {
	it('[FS-U01] title and artist scopes split the same word by the field it lives in', async () => {
		const filter = await requireFilter();
		expect(ids(filter(COLLISIONS, 'harbor', 'both'))).toEqual(['fs-a', 'fs-b', 'fs-c']);
		expect(ids(filter(COLLISIONS, 'harbor', 'title'))).toEqual(['fs-a', 'fs-c']);
		expect(ids(filter(COLLISIONS, 'harbor', 'artist'))).toEqual(['fs-b', 'fs-c']);
		// 'song' is in two titles and no artist.
		expect(ids(filter(COLLISIONS, 'song', 'both'))).toEqual(['fs-a', 'fs-b']);
		expect(ids(filter(COLLISIONS, 'song', 'title'))).toEqual(['fs-a', 'fs-b']);
		expect(ids(filter(COLLISIONS, 'song', 'artist'))).toEqual([]);
		// 'echo' is in one artist and no title.
		expect(ids(filter(COLLISIONS, 'echo', 'both'))).toEqual(['fs-a']);
		expect(ids(filter(COLLISIONS, 'echo', 'title'))).toEqual([]);
		expect(ids(filter(COLLISIONS, 'echo', 'artist'))).toEqual(['fs-a']);
	});

	it('[FS-U03] artist scope excludes missing, blank and invalid artists for non-empty queries', async () => {
		const filter = await requireFilter();
		const items = [
			{ id: 'fs-noartist', title: 'Solo Title' },
			{ id: 'fs-blankartist', title: 'Quiet Title', artist: '   ' },
			{ id: 'fs-badartist', title: 'Odd Title', artist: 42 },
			{ id: 'fs-nullartist', title: 'Null Title', artist: null },
			{ id: 'fs-hasartist', title: 'Plain Title', artist: 'Solo Artist' }
		] as LibraryItem[];
		// 'solo' is a title on the no-artist row and the artist of the last row.
		expect(ids(filter(items, 'solo', 'both'))).toEqual(['fs-noartist', 'fs-hasartist']);
		expect(ids(filter(items, 'solo', 'title'))).toEqual(['fs-noartist']);
		expect(ids(filter(items, 'solo', 'artist'))).toEqual(['fs-hasartist']);
		// 'title' is in every title; no artist field contains it.
		expect(ids(filter(items, 'title', 'artist'))).toEqual([]);
		expect(ids(filter(items, 'title', 'title'))).toEqual([
			'fs-noartist',
			'fs-blankartist',
			'fs-badartist',
			'fs-nullartist',
			'fs-hasartist'
		]);
		// The raw invalid artist value is never searchable in any scope (no
		// id, title or display artist above contains '42').
		for (const scope of ['both', 'title', 'artist'] as const) {
			expect(ids(filter(items, '42', scope)), scope).toEqual([]);
		}
	});

	it('[FS-U04] the stable-id title fallback is searchable in title/both, never in artist', async () => {
		const filter = await requireFilter();
		const items: LibraryItem[] = [
			{ id: 'fs-untitled-one' },
			{ id: 'fs-blank-one', title: '   ', artist: 'Harbor Lights' },
			{ id: 'fs-titled-one', title: 'Real Title', artist: 'Real Artist' }
		];
		expect(ids(filter(items, 'fs-untitled', 'both'))).toEqual(['fs-untitled-one']);
		expect(ids(filter(items, 'fs-untitled', 'title'))).toEqual(['fs-untitled-one']);
		expect(ids(filter(items, 'fs-untitled', 'artist'))).toEqual([]);
		// A blank title falls back to the id even when an artist is present.
		expect(ids(filter(items, 'FS-BLANK', 'title'))).toEqual(['fs-blank-one']);
		expect(ids(filter(items, 'FS-BLANK', 'artist'))).toEqual([]);
		expect(ids(filter(items, 'harbor', 'artist'))).toEqual(['fs-blank-one']);
		// A titled row never matches by its own id, in any scope.
		for (const scope of ['both', 'title', 'artist'] as const) {
			expect(ids(filter(items, 'fs-titled-one', scope)), scope).toEqual([]);
		}
	});

	it('[FS-U06] any invalid scope resolves safely to both without throwing', async () => {
		const filter = await requireFilter();
		const expectedBoth = ['fs-a', 'fs-b', 'fs-c'];
		const invalidScopes: unknown[] = [
			undefined,
			null,
			'',
			'album',
			'genre',
			'track',
			0,
			42,
			true,
			false,
			{},
			[],
			['title']
		];
		for (const scope of invalidScopes) {
			let result: LibraryItem[] | undefined;
			expect(() => {
				result = filter(COLLISIONS, 'harbor', scope);
			}, `scope ${JSON.stringify(scope) ?? String(scope)} must not throw`).not.toThrow();
			expect(ids(result as LibraryItem[]), `scope=${String(scope)}`).toEqual(expectedBoth);
			// The cross-field split must NOT happen for a bad scope: 'echo' is
			// artist-only on fs-a, and both still finds it.
			expect(ids(filter(COLLISIONS, 'echo', scope)), `scope=${String(scope)}`).toEqual(['fs-a']);
		}
	});
});
