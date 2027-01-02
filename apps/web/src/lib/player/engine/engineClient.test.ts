import { afterEach, expect, test, vi } from 'vitest';

import { EngineClient } from './engineClient.js';

const ENGINE_PROTOCOL = 3;

afterEach(() => {
	vi.useRealTimers();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

const nextManifest = {
	wasm: 'engine.next.wasm',
	worklet: 'engine.worklet.next.js',
	protocol: ENGINE_PROTOCOL,
	sha256: '00'.repeat(32)
};

function engineWithUpdate() {
	vi.stubGlobal('fetch', async (url: string) =>
		url.endsWith('current.json') ? Response.json(nextManifest) : new Response(new Uint8Array([0]))
	);
	return Object.assign(Object.create(EngineClient.prototype), {
		base: '/player-engine/',
		manifest: { wasm: 'engine.current.wasm', worklet: 'engine.worklet.current.js' }
	}) as EngineClient;
}

function open(protocol: number) {
	const sent: string[] = [];
	const link = {
		call: async ({ type }: { type: string }) => {
			sent.push(type);
			return { code: 1 };
		}
	};
	const engine = Object.assign(Object.create(EngineClient.prototype), { protocol: ENGINE_PROTOCOL, sessions: 0, link }) as EngineClient;
	const play = engine.open({
		trackId: 'track',
		playId: 'play',
		serverPub: `04${'00'.repeat(64)}`,
		durationMs: 1000,
		fetchPiece: () => new Promise(() => {}),
		protocol
	});
	return { play, sent };
}

test('a start reply in another protocol is refused as unsupported before the engine opens it', async () => {
	const other = open(ENGINE_PROTOCOL + 1);
	await expect(other.play).rejects.toMatchObject({ code: 'unsupported' });
	expect(other.sent).toEqual([]);

	const same = open(ENGINE_PROTOCOL);
	await expect(same.play).rejects.toMatchObject({ code: 'auth' });
	expect(same.sent).toEqual(['open']);
});

test('the engine and its worklet are fetched at the same time, and a failed one closes the context', async () => {
	const asked: string[] = [];
	const engine = Promise.withResolvers<Response>();
	const close = vi.fn(async () => {});
	vi.stubGlobal('fetch', (url: string) => {
		asked.push(url);
		if (!url.endsWith('current.json')) return engine.promise;
		return Promise.resolve(Response.json({ wasm: 'engine.a.wasm', worklet: 'engine.worklet.a.js', protocol: ENGINE_PROTOCOL, sha256: '' }));
	});
	vi.stubGlobal('AudioWorkletNode', class {});
	vi.stubGlobal('AudioContext', class {
		close = close;
		audioWorklet = { addModule: async (url: string) => void asked.push(url) };
	});

	const load = EngineClient.load();
	await vi.waitFor(() => expect(asked).toEqual(['current.json', 'engine.a.wasm', 'engine.worklet.a.js'].map((file) => `/player-engine/${file}`)));
	engine.resolve(new Response(null, { status: 503 }));
	await expect(load).rejects.toMatchObject({ code: 'wasm_failed' });
	expect(close).toHaveBeenCalledOnce();
});

test('a stalled WebAssembly compile falls back at the two-second upgrade deadline', async () => {
	vi.useFakeTimers();
	const engine = engineWithUpdate();
	const close = vi.fn(async () => {});
	vi.stubGlobal('AudioContext', class {
		close = close;
		audioWorklet = { addModule: async () => {} };
	});
	vi.stubGlobal('AudioWorkletNode', class {});
	vi.spyOn(crypto.subtle, 'digest').mockResolvedValue(new ArrayBuffer(32));
	const compile = vi.spyOn(WebAssembly, 'compile').mockImplementation(() => new Promise(() => {}));

	const result = vi.fn();
	void engine.forNextTrack().then(result);
	await vi.advanceTimersByTimeAsync(1999);
	expect(compile).toHaveBeenCalledOnce();
	expect(result).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(result).toHaveBeenCalledExactlyOnceWith(engine);
	expect(close).toHaveBeenCalledOnce();
});

test.each([
	{ loadMs: 0, resumeMs: 500 },
	{ loadMs: 1800, resumeMs: 200 }
])('a stalled replacement resume falls back after $resumeMs ms when loading takes $loadMs ms', async ({ loadMs, resumeMs }) => {
	vi.useFakeTimers();
	const engine = engineWithUpdate();
	const resume = vi.fn(() => new Promise<void>(() => {}));
	const dispose = vi.fn();
	const replacement = { context: { state: 'suspended', resume }, dispose } as unknown as EngineClient;
	vi.spyOn(EngineClient, 'load').mockImplementation(async () => {
		if (loadMs) await new Promise<void>((resolve) => setTimeout(resolve, loadMs));
		return replacement;
	});

	const result = vi.fn();
	void engine.forNextTrack().then(result);
	await vi.advanceTimersByTimeAsync(loadMs + resumeMs - 1);
	expect(resume).toHaveBeenCalledOnce();
	expect(result).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(1);
	expect(result).toHaveBeenCalledExactlyOnceWith(engine);
	expect(dispose).toHaveBeenCalledOnce();
});
