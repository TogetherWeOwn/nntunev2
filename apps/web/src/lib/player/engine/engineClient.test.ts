import { afterEach, expect, test, vi } from 'vitest';

import { EngineClient } from './engineClient.js';

const ENGINE_PROTOCOL = 3;

afterEach(() => vi.unstubAllGlobals());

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
		if (!url.endsWith('manifest.json')) return engine.promise;
		return Promise.resolve(Response.json({ wasm: 'engine.a.wasm', worklet: 'engine.worklet.a.js', protocol: ENGINE_PROTOCOL, sha256: '' }));
	});
	vi.stubGlobal('AudioWorkletNode', class {});
	vi.stubGlobal('AudioContext', class {
		close = close;
		audioWorklet = { addModule: async (url: string) => void asked.push(url) };
	});

	const load = EngineClient.load();
	await vi.waitFor(() => expect(asked).toEqual(['manifest.json', 'engine.a.wasm', 'engine.worklet.a.js'].map((file) => `/player-engine/${file}`)));
	engine.resolve(new Response(null, { status: 503 }));
	await expect(load).rejects.toMatchObject({ code: 'wasm_failed' });
	expect(close).toHaveBeenCalledOnce();
});
