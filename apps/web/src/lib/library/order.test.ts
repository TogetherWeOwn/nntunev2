import { describe, expect, it } from 'vitest';
import type { LibraryItem } from './cache.js';
import {   orderLibraryItems } from './order.js';

const ids = (items: readonly LibraryItem[]) => items.map((item) => item.id);

describe('transient library ordering', () => {

	it('sorts display titles by lowercase code units, retaining API order for ties', () => {
		const items: readonly LibraryItem[] = Object.freeze([
			Object.freeze({ id: 'z', title: 'Zulu', artist: 'Alpha' }),
			Object.freeze({ id: 'tie-z', title: 'alpha', artist: 'Zulu' }),
			Object.freeze({ id: 'id-fallback' }),
			Object.freeze({ id: 'accent-z', title: 'Éclair' }),
			Object.freeze({ id: 'tie-a', title: 'ALPHA', artist: 'Alpha' }),
			Object.freeze({ id: 'accent-a', title: 'éclair' }),
			Object.freeze({ id: 'astral', title: '🎵 Music' })
		]);
		const before = JSON.stringify(items);
		expect(ids(orderLibraryItems(items, 'title'))).toEqual([
			'tie-z', 'tie-a', 'id-fallback', 'z', 'accent-z', 'accent-a', 'astral'
		]);
		expect(JSON.stringify(items)).toBe(before);
		expect(ids(orderLibraryItems(items, 'original'))).toEqual(ids(items));
	});

	it('compares trimmed artists, puts unnamed last and never adds a secondary key', () => {
		const items: readonly LibraryItem[] = Object.freeze([
			Object.freeze({ id: 'missing', title: 'A' }),
			Object.freeze({ id: 'tie-z', title: 'Zulu', artist: ' echo ' }),
			Object.freeze({ id: 'blank', artist: '\t ' }),
			Object.freeze({ id: 'accent-z', artist: 'Écho' }),
			Object.freeze({ id: 'alpha', artist: 'Alpha' }),
			Object.freeze({ id: 'tie-a', title: 'Alpha', artist: 'Echo' }),
			Object.freeze({ id: 'accent-a', artist: 'écho' })
		]);
		expect(ids(orderLibraryItems(items, 'artist'))).toEqual([
			'alpha', 'tie-z', 'tie-a', 'accent-z', 'accent-a', 'missing', 'blank'
		]);
		expect(items[1].artist).toBe(' echo ');
	});
});
