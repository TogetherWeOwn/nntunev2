import { describe, expect, it } from 'vitest';

import { notReadyResponse } from './ready.js';

describe('notReadyResponse', () => {
	it('returns 503 with {ok:false} and a Retry-After header', async () => {
		const res = notReadyResponse(5);

		expect(res.status).toBe(503);
		expect(res.headers.get('retry-after')).toBe('5');
		await expect(res.json()).resolves.toEqual({ ok: false });
	});
});
