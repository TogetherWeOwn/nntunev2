import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('$app/env/private', () => ({ SESSION_API: undefined, CF_WEB_ANALYTICS_TOKEN: undefined }));

import { handle } from '../../hooks.server.js';
import { GUEST_ROUTES } from '#lib/shell/public-routes.js';

type HandleInput = Parameters<typeof handle>[0];

const files = {
	...import.meta.glob('/src/routes/**/+page.svelte'),
	...import.meta.glob('/src/routes/**/+server.ts'),
	...import.meta.glob('/src/routes/.well-known/**/+server.ts')
};
const routeIds = Object.keys(files).map((file) =>
	file.replace('/src/routes', '').replace(/\/\+(page\.svelte|server\.ts)$/, '') || '/'
);

async function visitAsGuest(routeId: string | null, pathname: string): Promise<Response> {
	const url = `https://nntune.com${pathname}`;
	const event = {
		url: new URL(url),
		request: new Request(url),
		locals: {},
		route: { id: routeId },
		cookies: { get: () => undefined }
	} as unknown as HandleInput['event'];
	const resolve = (async () => new Response('ok')) as HandleInput['resolve'];
	return handle({ event, resolve });
}

describe('signed-out visitors', () => {
	beforeEach(() => {
		vi.spyOn(console, 'log').mockImplementation(() => {});
	});

	it('only the guest allow-list names routes that exist', () => {
		for (const route of GUEST_ROUTES) expect(routeIds, route).toContain(route);
	});

	it('load the guest routes and nothing else', async () => {
		expect(routeIds.length).toBeGreaterThan(GUEST_ROUTES.length);
		for (const routeId of routeIds) {
			const response = await visitAsGuest(routeId, routeId);
			if ((GUEST_ROUTES as readonly string[]).includes(routeId)) {
				expect(response.status, routeId).toBe(200);
			} else if (routeId.startsWith('/api/')) {
				expect(response.status, routeId).toBe(401);
				expect(await response.json(), routeId).toMatchObject({ code: 'unauthorized' });
			} else {
				expect(response.status, routeId).toBe(303);
				expect(response.headers.get('location'), routeId).toBe('/login');
			}
		}
	});

	it('are denied on paths no route matches', async () => {
		const page = await visitAsGuest(null, '/no-such-page');
		expect(page.status).toBe(303);
		const api = await visitAsGuest(null, '/api/no-such-endpoint');
		expect(api.status).toBe(401);
	});
});
