import { describe, expect, it } from 'vitest';

import { notReadyResponse } from './ready.js';

describe('notReadyResponse', () => {
	it('returns 503 with {ok:false} and a Retry-After header', async () => {
		for (const { seconds, retryAfter } of [
			{ seconds: 5, retryAfter: '5' },
			{ seconds: 2.9, retryAfter: '2' },
			{ seconds: -1, retryAfter: '0' }
		]) {
			const res = notReadyResponse(seconds);

			expect(res.status).toBe(503);
			expect(res.headers.get('cache-control')).toBe('no-store');
			expect(res.headers.get('retry-after')).toBe(retryAfter);
			await expect(res.json()).resolves.toEqual({ ok: false });
		}
	});
});
