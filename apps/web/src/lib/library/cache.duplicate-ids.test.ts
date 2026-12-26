import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import {
	decodeSnapshot,
	
	libraryItemKey,
	
	
	
	toLibraryItems,
	
	
	type LibraryItem
} from './cache.js';

function item(id: string, extra: Record<string, unknown> = {}): LibraryItem {
	return { id, title: `Track ${id}`, ...extra };
}

function snapshotWith(items: unknown[]): string {
	return JSON.stringify({ savedAt: '2026-10-15T12:00:00.000Z', items });
}

describe('catalogue occurrence identity', () => {
	it('preserves repeated recordings within and across jobs without changing stream ids', () => {
		const rows = [
			item('recording-a', { occurrence_key: 'job-a:1' }),
			item('recording-a', { occurrence_key: 'job-a:2' }),
			item('recording-a', { occurrence_key: 'job-b:1' })
		];
		expect(toLibraryItems([...rows, rows[0]])).toEqual(rows);
		expect(decodeSnapshot(snapshotWith([...rows, rows[1]]))?.items).toEqual(rows);
	});

	it('does not collide occurrence keys with legacy stream ids', () => {
		const rows = [item('recording-a', { occurrence_key: 'job-a:1' }), item('job-a:1')];
		expect(toLibraryItems(rows)).toEqual(rows);
		expect(rows.map(libraryItemKey)).toEqual(['occurrence:job-a:1', 'id:job-a:1']);
	});
});

describe('toLibraryItems keeps duplicate library IDs out of keyed rendering', () => {
	it('deduplicates a bare-array payload, keeping the first occurrence and original order', () => {
		const result = toLibraryItems([item('b'), item('a'), item('b'), item('c'), item('a')]);
		expect(result?.map((i) => i.id)).toEqual(['b', 'a', 'c']);
	});

	it('does not merge data from a conflicting duplicate row into the first occurrence', () => {
		const first = { id: 'a', title: 'First Title', artist: 'First Artist' };
		const conflicting = { id: 'a', title: 'Other Title', artist: 'Other Artist', extra: 1 };
		expect(toLibraryItems([first, conflicting])).toEqual([first]);
	});

	it('keeps the first row per occurrence key even when stream IDs conflict', () => {
		const items = [
			{ id: 'a', occurrence_key: 'job:1', title: 'First' },
			{ id: 'b', occurrence_key: 'job:1', title: 'Other', artist: 'Other Artist' },
			{ id: 'b', occurrence_key: 'job:2', title: 'Other', artist: 'Other Artist' }
		];
		expect(toLibraryItems({ items })).toEqual([
			{ id: 'a', occurrence_key: 'job:1', title: 'First' },
			{ id: 'b', occurrence_key: 'job:2', title: 'Other', artist: 'Other Artist' }
		]);
	});

	it('keeps the first valid occurrence when invalid rows are interleaved', () => {
		const result = toLibraryItems([
			{ id: '' },
			{ title: 'no id at all' },
			item('a'),
			{ id: 42 },
			item('a', { title: 'Duplicate A' }),
			item('b')
		]);
		expect(result).toEqual([item('a'), item('b')]);
	});

	it('treats ids differing only by case as distinct keys', () => {
		expect(toLibraryItems([item('Track-A'), item('track-a'), item('Track-A')])?.map((i) => i.id)).toEqual([
			'Track-A',
			'track-a'
		]);
	});
});

describe('restored snapshots keep duplicate library IDs out of keyed rendering', () => {

	it('deduplicates before the count cap so unique rows past the cap position survive', () => {
		const rows = [
			...Array.from({ length: 101 }, () => item('dup')),
			...Array.from({ length: 100 }, (_, i) => item(`t${i}`))
		];
		const decoded = decodeSnapshot(snapshotWith(rows));
		expect(decoded?.items).toHaveLength(101);
		expect(decoded?.items[0]?.id).toBe('dup');
		expect(decoded?.items.at(-1)?.id).toBe('t99');
		expect(new Set(decoded?.items.map((i) => i.id)).size).toBe(decoded?.items.length);
	});
});
