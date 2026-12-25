import { readFileSync } from 'node:fs';
import { afterEach, expect, test, vi } from 'vitest';
import { createProtectedStarter } from './start.js';

vi.mock('./ProtectedAudio.svelte', () => ({ default: {} }));

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

// Exercise the real manifest, WASM loader and playback with only the audio device
// and worklet messages simulated. Only the original context is already unlocked.
test.each([[2, 3], [3, 2]])('v%i to v%i keeps a playable context across idle suspension', async (before, after) => {
	vi.useFakeTimers();
	let protocol = before;
	let downloadMs = 0;
	let policy: 'deny' | 'pending' | 'allow' = 'deny';
	const contexts: Context[] = [];
	class Context {
		state = 'suspended';
		currentTime = 0;
		audioWorklet = { addModule: async () => {} };
		constructor() { contexts.push(this); }
		readonly destination = {};
		readonly routes: unknown[] = [];
		readonly gain = {
			connect: (target: unknown) => this.routes.push(target),
			disconnect: () => { this.routes.length = 0; }
		};
		readonly inputs: unknown[] = [];
		createGain() { return this.gain; }
		async suspend() { this.state = 'suspended'; }
		async close() { this.state = 'closed'; }
		async resume() {
			if (this.state === 'closed') throw new DOMException('closed', 'InvalidStateError');
			if (this !== contexts[0]) {
				if (policy === 'deny') throw new DOMException('blocked', 'NotAllowedError');
				if (policy === 'pending') {
					// Some browsers leave resume pending until another gesture.
					queueMicrotask(() => vi.advanceTimersByTime(500));
					return new Promise<void>(() => {});
				}
			}
			this.state = 'running';
		}
	}
	vi.stubGlobal('AudioContext', Context);
	vi.stubGlobal('AudioWorkletNode', class {
		port = {
			onmessage: (_event: { data: unknown }) => {},
			postMessage: ({ type, id, playing }: { type: string; id: number; playing: boolean }) => {
				if (type === 'begin') this.send({ type: 'reply', id, pub: new ArrayBuffer(65) });
				if (type === 'open') this.send({ type: 'reply', id, code: 0 });
				if (type === 'piece' || type === 'play') this.send({
					type: 'status', hasInfo: true, decodedUntilMs: 500, positionMs: 0, queued: 1,
					at: 0, fault: 0, state: playing ? 'playing' : 'paused'
				});
			}
		};
		constructor(private context: Context) { this.send({ type: 'ready', protocol }); }
		send(data: unknown) { queueMicrotask(() => this.port.onmessage({ data })); }
		connect(target: unknown) { this.context.inputs.push(target); }
		disconnect() { this.context.inputs.length = 0; }
	});
	vi.stubGlobal('fetch', async (path: string) => {
		if (path.endsWith('/current.json') && protocol === 2) return new Response(null, { status: 404 });
		if (path.endsWith('.wasm')) await vi.advanceTimersByTimeAsync(downloadMs);
		return new Response(readFileSync(new URL('../../../../static' + path, import.meta.url)));
	});

	const starter = createProtectedStarter(async () => ({ kind: 'piece', bytes: new ArrayBuffer(1) }));
	const grants: number[] = [];
	async function play(trackId: string, playId?: string) {
		const result = await starter.start({ trackId, playbackSessionId: 'tab', playId }, async (_, version) => {
			grants.push(version!);
			return { status: 200, headers: new Headers(), data: {
				protocol: version, serverPub: '04' + '00'.repeat(64), playId: trackId, durationMs: 500
			} };
		});
		const play = result!.play!;
		await play.playback.play();
		const active = contexts.filter(c => c.state === 'running');
		expect(active).toHaveLength(1);
		const [current] = active;
		expect(current!.inputs).toEqual([current!.gain]);
		expect(current!.routes).toHaveLength(1);
		expect(current!.routes[0]).toBe(current!.destination);
		expect(contexts.filter(c => c.routes.length)).toEqual(active);
		return play;
	}

	try {
		const first = await play('first');
		protocol = after;
		expect(await play('first', first.playId)).toBe(first);
		expect(contexts).toHaveLength(1);
		first.close();
		protocol = before;
		(await play('reuse')).close();
		protocol = after;
		(await play('fast')).close();
		downloadMs = 1150;
		(await play('slow')).close();
		await vi.advanceTimersByTimeAsync(1000);
		expect(contexts[0]!.state).toBe('suspended');
		downloadMs = 0;
		policy = 'pending';
		(await play('idle')).close();
		expect(contexts.map(c => c.state)).toEqual(['running', 'closed', 'closed', 'closed']);
		policy = 'allow';
		// A song plays on while its successor's grant is open, and after a refusal.
		protocol = before;
		const kept = await play('kept');
		protocol = after;
		const refused = new Error('refused');
		await expect(starter.start({ trackId: 'refused', playbackSessionId: 'tab' }, async (_, version) => {
			expect(version).toBe(after);
			expect([contexts[0]!.state, contexts[0]!.routes.length]).toEqual(['running', 1]);
			throw refused;
		})).rejects.toBe(refused);
		expect(kept.playback.state).toBe('playing');
		expect(contexts.map(c => c.state)).toEqual(['running', 'closed', 'closed', 'closed', 'closed']);
		kept.close();
		downloadMs = 1150;
		(await play('permitted')).close();
		expect(grants).toEqual([before, before, before, before, before, before, before, after]);
		expect(contexts.map(c => c.state)).toEqual(['closed', 'closed', 'closed', 'closed', 'closed', 'running']);
	} finally {
		starter.dispose();
	}
	await Promise.resolve();
	expect(contexts.every(c => c.state === 'closed' && !c.routes.length && !c.inputs.length)).toBe(true);
});
