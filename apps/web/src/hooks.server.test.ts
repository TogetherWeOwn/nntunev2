import { text } from '@sveltejs/kit';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const bindings = vi.hoisted(() => ({
	CF_WEB_ANALYTICS_TOKEN: undefined as string | undefined,
	PROTECTED_PLAYER: undefined as string | undefined
}));
vi.mock('$app/env/private', () => ({
	SESSION_API: undefined,
	TEST_SITE_ORIGIN: undefined,
	get CF_WEB_ANALYTICS_TOKEN() {
		return bindings.CF_WEB_ANALYTICS_TOKEN;
	},
	get PROTECTED_PLAYER() {
		return bindings.PROTECTED_PLAYER;
	}
}));

import { handle } from './hooks.server.js';
import { GUEST_ROUTES } from '#lib/shell/public-routes.js';

const TOKEN = 'cd'.repeat(16);
const PAGE = '<html><head><title>x</title></head><body></body></html>';

type HandleInput = Parameters<typeof handle>[0];
type ResolveOptions = Parameters<HandleInput['resolve']>[1];

async function renderRequest(
	url = 'https://nntune.test/',
	route: string | null = '/',
	options: { response?: Response; method?: string; session?: string; page?: string } = {}
): Promise<Response> {
	const event = {
		url: new URL(url),
		request: new Request(url, { method: options.method }),
		locals: {},
		route: { id: route },
		cookies: { get: () => options.session }
	} as unknown as HandleInput['event'];
	const resolve = (async (_event: unknown, resolveOptions?: ResolveOptions) => {
		if (options.response) return options.response;
		const page = options.page ?? PAGE;
		const html = resolveOptions?.transformPageChunk
			? await resolveOptions.transformPageChunk({ html: page, done: true })
			: page;
		return new Response(html ?? '', { headers: { 'content-type': 'text/html' } });
	}) as HandleInput['resolve'];
	return handle({ event, resolve });
}

async function render(): Promise<string> {
	return (await renderRequest()).text();
}

describe('handle RUM beacon', () => {
	beforeEach(() => {
		vi.spyOn(console, 'log').mockImplementation(() => {});
		bindings.CF_WEB_ANALYTICS_TOKEN = undefined;
	});

	it('serves one beacon per page with a site token', async () => {
		bindings.CF_WEB_ANALYTICS_TOKEN = TOKEN;
		const html = await render();
		expect(html.match(/data-site-token=/g)).toHaveLength(1);
		expect(html).toContain(`data-site-token="${TOKEN}"`);
	});

	it('redirects before rendering client-only member pages and the admin entry', async () => {
		for (const [path, route] of [['/%6cibrary', '/library'], ['/admin', null]] as const) {
			const response = await renderRequest('https://nntune.com' + path, route);
			expect(response.status).toBe(303);
			expect(response.headers.get('location')).toBe('/login?next=' + encodeURIComponent(path));
			expect(response.headers.get('cache-control')).toBe('private, no-store');
		}
	});

	it('serves the www home and directs sign-in to the apex', async () => {
		const home = await renderRequest('https://www.nntune.com/');
		expect(home.status).toBe(200);
		const login = await renderRequest('https://www.nntune.com/login?next=%2Flibrary', '/login');
		expect(login.status).toBe(308);
		expect(login.headers.get('location')).toBe('https://nntune.com/login?next=%2Flibrary');
	});
});

describe('first-load titles', () => {
	// A client-rendered page's shell has no title of its own until the app hydrates.
	const SHELL = '<html><head><meta charset="utf-8"></head><body><div>%sveltekit.body%</div></body></html>';

	it('names a client-rendered song or playlist in its shell and leaves a rendered title alone', async () => {
		const titles = async (path: string, route: string, page = SHELL) =>
			(await (await renderRequest('http://localhost' + path, route, { page })).text()).match(/<title>[^<]*<\/title>/g);
		expect(await titles('/track/0ed0bcfc-ffd4-5be3-8395-03d4708562f7', '/track/[mbid]')).toEqual(['<title>Song — NNTune</title>']);
		expect(await titles('/playlist/qKJkG2sT5YT2F9hUluNQ7g', '/playlist/[id]')).toEqual(['<title>Playlist — NNTune</title>']);
		expect(await titles('/settings', '/settings', PAGE)).toEqual(['<title>x</title>']);
	});
});

describe('handle error references', () => {
	beforeEach(() => {
		vi.spyOn(console, 'log').mockImplementation(() => {});
		bindings.CF_WEB_ANALYTICS_TOKEN = undefined;
	});

	it('adds a matching JSON reference to an otherwise empty range error', async () => {
		const response = await renderRequest('https://nntune.com/api/health', '/api/health', {
			response: new Response(null, {
				status: 416,
				headers: { 'content-type': 'audio/wav', 'content-length': '0', 'content-range': 'bytes */262144' }
			})
		});
		const reference = response.headers.get('x-request-id');
		expect(reference).toMatch(/^[a-f0-9]{16}$/);
		expect(response.status).toBe(416);
		expect(response.headers.get('content-type')).toBe('application/json');
		expect(response.headers.get('content-length')).toBeNull();
		expect(response.headers.get('content-range')).toBe('bytes */262144');
		expect(await response.json()).toEqual({ request_id: reference });
		expect(console.log).toHaveBeenLastCalledWith(expect.objectContaining({
			fields: expect.objectContaining({ request_id: reference, status_code: 416 })
		}));
	});

	it('keeps a HEAD error bodyless and returns its reference in the header', async () => {
		const response = await renderRequest('https://nntune.com/api/health', '/api/health', {
			method: 'HEAD', response: new Response(null, { status: 416 })
		});
		expect(response.status).toBe(416);
		expect(response.headers.get('x-request-id')).toMatch(/^[a-f0-9]{16}$/);
		expect(response.body).toBeNull();
	});
});

describe('frame protection', () => {
	const csp = "default-src 'self'; frame-ancestors 'none'";
	const page = () => new Response(PAGE, { headers: { 'content-type': 'text/html', 'content-security-policy': csp } });

	beforeEach(() => {
		vi.spyOn(console, 'log').mockImplementation(() => {});
	});

	it('lets any site frame the embed card and nothing else', async () => {
		const embed = await renderRequest('https://nntune.com/embed/track/x', '/embed/[kind]/[id]', { response: page() });
		expect(embed.headers.get('x-frame-options')).toBeNull();
		expect(embed.headers.get('content-security-policy')).toBe("default-src 'self'; frame-ancestors *");
		for (const route of ['/s/[kind]/[id]', '/', '/login']) {
			const other = await renderRequest('https://nntune.com' + route, route, { response: page() });
			expect(other.headers.get('x-frame-options'), route).toBe('DENY');
			expect(other.headers.get('content-security-policy'), route).toBe(csp);
		}
	});
});

describe('protected player script policy', () => {
	const csp = "default-src 'self'; script-src 'self' 'nonce-abc'; script-src-attr 'unsafe-hashes'; frame-ancestors 'none'";
	const policy = async () => {
		const page = new Response(PAGE, { headers: { 'content-type': 'text/html', 'content-security-policy': csp } });
		return (await renderRequest('https://nntune.com/', '/', { response: page })).headers.get('content-security-policy');
	};

	beforeEach(() => {
		vi.spyOn(console, 'log').mockImplementation(() => {});
		bindings.PROTECTED_PLAYER = undefined;
	});

	it('adds only the WebAssembly token, and only when the switch is not off', async () => {
		for (const mode of [undefined, 'off', 'true', 'ON', '']) {
			bindings.PROTECTED_PLAYER = mode;
			expect(await policy(), String(mode)).toBe(csp);
		}
		for (const mode of ['admin', 'on']) {
			bindings.PROTECTED_PLAYER = mode;
			expect(await policy(), mode).toBe(csp.replace("script-src 'self'", "script-src 'wasm-unsafe-eval' 'self'"));
		}
	});
});

describe('signed-out visitors', () => {
	const files = {
		...import.meta.glob('/src/routes/**/+page.svelte'),
		...import.meta.glob('/src/routes/**/+server.ts'),
		...import.meta.glob('/src/routes/.well-known/**/+server.ts')
	};
	const routeIds = Object.keys(files).map((file) =>
		file.replace('/src/routes', '').replace(/\/\+(page\.svelte|server\.ts)$/, '') || '/'
	);

	beforeEach(() => {
		vi.spyOn(console, 'log').mockImplementation(() => {});
	});

	it('only the guest allow-list names routes that exist', () => {
		for (const route of GUEST_ROUTES) expect(routeIds, route).toContain(route);
	});

	it('load the guest routes and nothing else', async () => {
		expect(routeIds.length).toBeGreaterThan(GUEST_ROUTES.length);
		for (const routeId of routeIds) {
			const response = await renderRequest('https://nntune.com' + routeId, routeId);
			if ((GUEST_ROUTES as readonly string[]).includes(routeId)) {
				expect(response.status, routeId).toBe(200);
			} else if (routeId.startsWith('/api/')) {
				expect(response.status, routeId).toBe(401);
				expect(await response.json(), routeId).toMatchObject({ code: 'unauthorized' });
			} else {
				expect(response.status, routeId).toBe(303);
				expect(response.headers.get('location'), routeId).toBe('/login?next=' + encodeURIComponent(routeId));
			}
		}
	});

	it('are denied on paths no route matches', async () => {
		expect((await renderRequest('https://nntune.com/no-such-page', null)).status).toBe(303);
		const denied = await renderRequest('https://nntune.com/api/no-such-endpoint', null);
		expect(denied.status).toBe(401);
		const reference = denied.headers.get('x-request-id');
		expect(reference).toMatch(/^[0-9a-f]{16}$/);
		expect(await denied.json()).toMatchObject({ code: 'unauthorized', request_id: reference });
	});
});
