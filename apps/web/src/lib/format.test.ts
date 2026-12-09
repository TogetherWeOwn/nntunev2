import { describe, expect, it } from 'vitest';

import { formatBytes, formatCount, formatCountShort } from './format.js';

describe('formatBytes', () => {
	it('rolls over to the next unit when rounding reaches 1024', () => {
		expect(formatBytes(1048575)).toBe('1 MB');
		expect(formatBytes(1073741823)).toBe('1 GB');
	});

	it('handles sub-byte and non-finite input as zero bytes', () => {
		expect(formatBytes(0.5)).toBe('0.5 B');
		expect(formatBytes(NaN)).toBe('0 B');
		expect(formatBytes(Infinity)).toBe('0 B');
	});
});

describe('play counts', () => {
	it('shows whole numbers below 10,000 and compact ones above', () => {
		expect(formatCountShort(1234)).toBe('1,234');
		expect(formatCountShort(9999)).toBe('9,999');
		expect(formatCountShort(12_345)).toBe('12.3K');
		expect(formatCountShort(1_200_000)).toBe('1.2M');
		expect(formatCount(1_200_000)).toBe('1,200,000');
	});
});
