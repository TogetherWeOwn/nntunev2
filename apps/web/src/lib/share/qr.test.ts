import { describe, expect, it } from 'vitest';
import { qrMatrix, qrSvg, readableAccent } from './qr.js';

const X_V1 = [
	'#######.#.....#######',
	'#.....#..#.#..#.....#',
	'#.###.#..#.##.#.###.#',
	'#.###.#.#.##..#.###.#',
	'#.###.#.###.#.#.###.#',
	'#.....#.####..#.....#',
	'#######.#.#.#.#######',
	'........##.##........',
	'#...#.###..#.#####..#',
	'####.......##..#.#.##',
	'#.....####.#..#####..',
	'###....#.#...##.#.#..',
	'##.##.###...###...##.',
	'........#...###...#..',
	'#######.#...##.....#.',
	'#.....#..#.##..#.#.#.',
	'#.###.#.#.##..#######',
	'#.###.#....##..#.#.##',
	'#.###.#..#.#..#####..',
	'#.....#..##..##.#.#..',
	'#######.#.#.###...#.#'
];

describe('qr', () => {
	it('encodes a known payload bit for bit', () => {
		expect(qrMatrix('x').map((row) => row.map((dark) => (dark ? '#' : '.')).join(''))).toEqual(X_V1);
	});

	it('grows the version with the payload and refuses what version 10 cannot hold', () => {
		expect(qrMatrix('a'.repeat(100))).toHaveLength(41);
		const maxPayload = qrMatrix('a'.repeat(213));
		const changedLastByte = qrMatrix('a'.repeat(212) + 'b');
		expect(maxPayload).toHaveLength(57);
		expect(changedLastByte).toHaveLength(57);
		expect(changedLastByte).not.toEqual(maxPayload);
		expect(() => qrMatrix('a'.repeat(214))).toThrow(RangeError);
	});

	it('keeps accent colours scannable on the plate', () => {
		expect(readableAccent('#7c9aff')).not.toBe('#7c9aff');
		expect(readableAccent('#2f4fe0')).toBe('#2f4fe0');
		expect(readableAccent('var(--nt-accent)')).toBe('#0b0d12');
		expect(qrSvg(qrMatrix('x'), { accent: '"><script>' })).not.toContain('<script>');
	});

	it('chooses the first rounded accent that meets 4.5:1 contrast on white', () => {
		expect(readableAccent('#919191')).toBe('#707071');
	});
});
