import { expect, it } from 'vitest';
import { moved } from './playlist-rows.js';

it('moves one entry and leaves the list alone when the move goes nowhere', () => {
	expect(moved(['a', 'b', 'c', 'd'], 0, 2)).toEqual(['b', 'c', 'a', 'd']);
	expect(moved(['a', 'b', 'c', 'd'], 3, 1)).toEqual(['a', 'd', 'b', 'c']);
	expect(moved(['a', 'b'], 0, 5)).toEqual(['a', 'b']);
	expect(moved(['a', 'b'], -1, 0)).toEqual(['a', 'b']);
});
