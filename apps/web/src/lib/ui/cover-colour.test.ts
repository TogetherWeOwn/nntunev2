import { describe, expect, it } from 'vitest';
import { dominantColour } from './cover-colour.js';

const pixels = (...colours: [number, number, number, number?][]) =>
	Uint8ClampedArray.from(colours.flatMap(([r, g, b, a = 255]) => [r, g, b, a]));

describe('dominantColour', () => {
	it('picks the most common vivid colour', () => {
		const data = pixels([200, 30, 30], [200, 30, 30], [30, 30, 200]);
		expect(dominantColour(data)).toBe('#c81e1e');
	});

	it('ignores greys, near-black, near-white and transparent pixels', () => {
		expect(dominantColour(pixels([128, 128, 128], [10, 10, 10], [250, 250, 250], [200, 30, 30, 0]))).toBeNull();
		expect(dominantColour(pixels([250, 250, 250], [200, 30, 30]))).toBe('#c81e1e');
	});

	it('has no colour for an empty image', () => {
		expect(dominantColour(new Uint8ClampedArray())).toBeNull();
	});
});
