import { expect, it } from 'vitest';
import { BUILD_SHA } from '#lib/build.js';
import { GET } from './+server';

it('serves the baked SHA uncached, whatever the runtime env says', async () => {
	const platform = { env: { BUILD_SHA: 'f'.repeat(40) } };
	const response = await GET({ platform } as never);

	expect(await response.json()).toEqual({ sha: BUILD_SHA });
	expect(response.headers.get('cache-control')).toBe('no-store');
});
