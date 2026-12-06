import { describe, expect, it } from 'vitest';

import { formatBytes, formatDuration } from './format.js';

describe('formatDuration', () => {
	it('formats hours as h:mm:ss', () => {
		expect(formatDuration(3600)).toBe('1:00:00');
		expect(formatDuration(3723)).toBe('1:02:03');
	});
});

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
