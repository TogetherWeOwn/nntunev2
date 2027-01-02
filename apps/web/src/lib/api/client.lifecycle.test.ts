import { describe, expect, it, vi } from 'vitest';
import { ApiClient } from './client.js';
import { onPaywall } from '../billing/planLimit.js';

function deferred<T>() {
	let resolve!: (value: T) => void;
	const promise = new Promise<T>((done) => (resolve = done));
	return { promise, resolve };
}

describe('component-scoped API cancellation', () => {
	it('aborts the transport when its owner leaves', async () => {
		const scope = new AbortController();
		let transport: AbortSignal | null | undefined;
		const fetchFn: typeof fetch = vi.fn((_input, init) => {
			transport = init?.signal;
			return new Promise<Response>((_resolve, reject) => {
				transport?.addEventListener('abort', () => reject(transport?.reason), { once: true });
			});
		});
		const client = new ApiClient({ baseUrl: 'https://api.example.test', fetchFn, signal: scope.signal });
		const pending = client.logout().catch((error: unknown) => error);
		scope.abort();
		expect(transport?.aborted).toBe(true);
		expect(await pending).toBe(scope.signal.reason);
	});

	for (const status of [200, 401, 402, 429]) {
		it(`ignores a ${status} body that finishes after its owner leaves`, async () => {
			const scope = new AbortController();
			const reading = deferred<void>();
			let stream!: ReadableStreamDefaultController<Uint8Array>;
			const body = new ReadableStream<Uint8Array>({
				start(controller) { stream = controller; },
				pull() { reading.resolve(); }
			}, { highWaterMark: 0 });
			const listener = vi.fn();
			const unsubscribe = onPaywall(listener);
			try {
				const client = new ApiClient({
					baseUrl: 'https://api.example.test',
					fetchFn: async () => new Response(body, { status }),
					signal: scope.signal
				});
				const pending = client.finishMagicLink('fixture-token').catch((error: unknown) => error);
				await reading.promise;
				scope.abort();
				stream.enqueue(new TextEncoder().encode(JSON.stringify({ ok: true })));
				stream.close();
				expect(await pending).toBe(scope.signal.reason);
				expect(listener).not.toHaveBeenCalled();
			} finally {
				unsubscribe();
			}
		});
	}

	it.each([
		['finishes a sign-in', (client: ApiClient) => client.finishMagicLink('fixture-token'), 'keeps-unsent'],
		['only asks for a link', (client: ApiClient) => client.requestMagicLink('a@example.test'), null]
	])('says that it keeps what was not sent when it %s', async (_, send, says) => {
		const fetchFn = vi.fn(async (_url: RequestInfo | URL, _init?: RequestInit) => Response.json({ ok: true }));
		await send(new ApiClient({ baseUrl: 'https://api.example.test', fetchFn }));
		expect(fetchFn.mock.calls.map(([, init]) => new Headers(init?.headers).get('x-nntune-session-binding'))).toEqual([says]);
		expect(new Headers(fetchFn.mock.calls[0]![1]?.headers).get('x-nntune-page')).toBe('1');
	});

	it('does not start a request from an already-abandoned client', async () => {
		const scope = new AbortController();
		scope.abort();
		const fetchFn = vi.fn(async () => new Response('{"ok":true}'));
		const client = new ApiClient({ baseUrl: 'https://api.example.test', fetchFn, signal: scope.signal });
		await expect(client.logout()).rejects.toBe(scope.signal.reason);
		expect(fetchFn).not.toHaveBeenCalled();
	});
});
