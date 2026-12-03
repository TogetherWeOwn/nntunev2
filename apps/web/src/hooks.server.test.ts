import { beforeEach, describe, expect, it, vi } from 'vitest';

const bindings = vi.hoisted(() => ({ CF_WEB_ANALYTICS_TOKEN: undefined as string | undefined }));
vi.mock('$app/env/private', () => ({
	get CF_WEB_ANALYTICS_TOKEN() {
		return bindings.CF_WEB_ANALYTICS_TOKEN;
	}
}));

import { handle } from './hooks.server.js';

// Low-entropy synthetic site token: 32 lowercase hex characters.
const TOKEN = 'cd'.repeat(16);
const PAGE = '<html><head><title>x</title></head><body></body></html>';

type HandleInput = Parameters<typeof handle>[0];
type ResolveOptions = Parameters<HandleInput['resolve']>[1];

async function render(): Promise<string> {
	const event = {
		request: new Request('https://nntune.test/'),
		locals: {},
		route: { id: '/' }
	} as unknown as HandleInput['event'];
	const resolve = (async (_event: unknown, options?: ResolveOptions) => {
		const html = options?.transformPageChunk
			? await options.transformPageChunk({ html: PAGE, done: true })
			: PAGE;
		return new Response(html ?? '', { headers: { 'content-type': 'text/html' } });
	}) as HandleInput['resolve'];
	const response = await handle({ event, resolve });
	return response.text();
}

describe('handle RUM beacon', () => {
	beforeEach(() => {
		vi.spyOn(console, 'log').mockImplementation(() => {});
		bindings.CF_WEB_ANALYTICS_TOKEN = undefined;
	});

	it('serves pages unchanged without a site token', async () => {
		expect(await render()).toBe(PAGE);
	});

	it('serves one beacon per page with a site token', async () => {
		bindings.CF_WEB_ANALYTICS_TOKEN = TOKEN;
		const html = await render();
		expect(html.match(/data-site-token=/g)).toHaveLength(1);
		expect(html).toContain(`data-site-token="${TOKEN}"`);
	});
});
