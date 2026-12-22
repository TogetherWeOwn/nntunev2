import { expect, it } from 'vitest';
import pkg from '../../../../package.json';
import { GET } from './+server';

it('reports only the package version, uncached', async () => {
	const response = await GET({} as never);

	expect(await response.json()).toEqual({ ok: true, version: pkg.version });
	expect(response.headers.get('cache-control')).toBe('no-store');
});
