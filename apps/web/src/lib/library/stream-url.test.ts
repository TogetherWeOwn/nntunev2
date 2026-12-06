import { describe, expect, it } from 'vitest';

import { resolveStreamUrl } from './stream-url.js';

describe('resolveStreamUrl', () => {

	it('returns empty for a whitespace-only streamUrl', () => {
		for (const blank of ['   ', '\t\n ', ' ']) {
			expect(resolveStreamUrl({ streamUrl: blank }), JSON.stringify(blank)).toBe('');
		}
	});

	it('trims padding around a real stream URL', () => {
		expect(resolveStreamUrl({ streamUrl: '  /api/demo/audio  ' })).toBe('/api/demo/audio');
	});
});
