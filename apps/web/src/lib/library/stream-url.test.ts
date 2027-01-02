import { describe, expect, it } from 'vitest';

import { resolveStreamUrl } from './stream-url.js';

describe('resolveStreamUrl', () => {
	it('returns empty for a whitespace-only streamUrl', () => {
		for (const blank of ['   ', '\t\n ', ' ']) {
			expect(resolveStreamUrl({ streamUrl: blank }), JSON.stringify(blank)).toBe('');
		}
	});

	it.each([' \u0000 ', '\u001f', '\u0085', '\t\u0000 \u001f\n\u0085'])(
		'returns empty for controls and whitespace in %j',
		(streamUrl) => {
			expect(resolveStreamUrl({ streamUrl })).toBe('');
		}
	);

	it.each([
		['!', '!'],
		['  /api/demo/audio?track=coral  ', '/api/demo/audio?track=coral']
	])('preserves the trimmed stream URL for %j', (streamUrl, expected) => {
		expect(resolveStreamUrl({ streamUrl })).toBe(expected);
	});
});
