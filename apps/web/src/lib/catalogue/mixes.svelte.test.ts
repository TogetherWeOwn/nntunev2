import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { AUTH_GENERATION_KEY } from '../auth-fence.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));

function setupBrowser() {
	const entries: Record<string, string> = Object.create(null);
	const local = Object.assign(entries, {
		getItem: (key: string) => entries[key] ?? null,
		setItem: (key: string, value: string) => void Reflect.set(entries, key, value),
		removeItem: (key: string) => void Reflect.deleteProperty(entries, key)
	});
	const sessionEntries: Record<string, string> = Object.create(null);
	const session = Object.assign(sessionEntries, {
		getItem: (key: string) => sessionEntries[key] ?? null,
		setItem: (key: string, value: string) => void Reflect.set(sessionEntries, key, value),
		removeItem: (key: string) => void Reflect.deleteProperty(sessionEntries, key)
	});
	const win = Object.assign(new EventTarget(), { localStorage: local, sessionStorage: session });
	vi.stubGlobal('window', win);
	vi.stubGlobal('caches', { keys: async () => [], open: async () => {}, delete: async () => true });
	return { writeGen: (value: string) => local.setItem(AUTH_GENERATION_KEY, value) };
}

const mixPayload = (who: string) => ({
	generated_for: '2026-01-01',
	week: '2026-W01',
	reason: null,
	mixes: [{
		id: 'daily-1',
		kind: 'daily',
		title: 'Daily Mix 1',
		subtitle: `For ${who}`,
		tracks: [{ mbid: '00000000-0000-4000-8000-000000000001', title: `${who} Song`, artist: who, available: true }],
		missing: []
	}]
});

describe('mixes recovery after missed switch mid-load', () => {
	beforeEach(() => {
		vi.resetModules();
	});
	afterEach(() => {
		vi.restoreAllMocks();
		vi.unstubAllGlobals();
	});

	for (const outcome of ['success', 'error'] as const) {
		it(`retires the stale owner and reloads for the new listener when the first load ends with ${outcome}`, async () => {
			const browser = setupBrowser();
			browser.writeGen('gen-A');
			const first = Promise.withResolvers<Response>();
			let calls = 0;
			vi.stubGlobal('fetch', vi.fn(() => {
				calls += 1;
				if (calls === 1) return first.promise;
				return Promise.resolve(Response.json(mixPayload('B')));
			}));

			const { listener } = await import('../listener/index.svelte.js');
			const { mixes } = await import('./mixes.svelte.js');

			const rev0 = listener.revision;
			const switches: string[] = [];
			const off = listener.onSwitch((reason) => switches.push(reason));

			const loading = mixes.load();
			await vi.waitFor(() => expect(calls).toBe(1));
			expect(mixes.state.kind).toBe('loading');

			browser.writeGen('gen-B');
			if (outcome === 'success') first.resolve(Response.json(mixPayload('A')));
			else first.resolve(new Response(JSON.stringify({ code: 'internal_error', message: 'boom' }), { status: 500, headers: { 'content-type': 'application/json' } }));

			await loading;
			expect(switches).toEqual(['stale']);
			expect(listener.revision).toBe(rev0 + 1);
			expect(listener.current).toBeNull();

			await mixes.load();
			expect(mixes.state.kind).toBe('ready');
			if (mixes.state.kind === 'ready') {
				expect(mixes.state.data.mixes[0]?.subtitle).toBe('For B');
			}
			off();
		});
	}
});
