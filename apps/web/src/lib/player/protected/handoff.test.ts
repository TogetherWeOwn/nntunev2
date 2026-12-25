import { readFileSync } from 'node:fs';
import { afterEach, expect, test, vi } from 'vitest';
import { createProtectedStarter } from './start.js';

vi.mock('./ProtectedAudio.svelte', () => ({ default: {} }));

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

type Stage = 'download' | 'module' | 'start';

// Exercise the real manifest, WASM loader and playback with only the audio device
// and worklet messages simulated. Only the original context is already unlocked.
function browser(protocol: number) {
	vi.useFakeTimers();
	const web = {
		protocol, downloadMs: 0, policy: 'deny' as 'deny' | 'pending' | 'allow',
		// Loading the engine stops at this stage until `finish` is called.
		stall: undefined as { at: Stage; reached: () => void; finish?: () => void; cancelled?: boolean } | undefined
	};
	async function pass(stage: Stage) {
		const stall = web.stall;
		if (stall?.at === stage) await new Promise<void>((resolve) => { stall.finish = resolve; stall.reached(); });
	}
	const contexts: Context[] = [];
	class Context {
		state = 'suspended';
		currentTime = 0;
		worklets = 0;
		audioWorklet = { addModule: () => pass('module') };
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
				if (web.policy === 'deny') throw new DOMException('blocked', 'NotAllowedError');
				if (web.policy === 'pending') {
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
		constructor(private context: Context) {
			context.worklets += 1;
			const ready = { type: 'ready', protocol: web.protocol };
			if (web.stall?.at === 'start') void pass('start').then(() => this.send(ready));
			else this.send(ready);
		}
		send(data: unknown) { queueMicrotask(() => this.port.onmessage({ data })); }
		connect(target: unknown) { this.context.inputs.push(target); }
		disconnect() { this.context.inputs.length = 0; }
	});
	vi.stubGlobal('fetch', async (path: string, init?: RequestInit) => {
		if (path.endsWith('/current.json') && web.protocol === 2) return new Response(null, { status: 404 });
		const { stall } = web, signal = init?.signal;
		if (path.endsWith('.wasm') && stall?.at === 'download') {
			return new Response(new ReadableStream({
				start: (body) => {
					body.enqueue(new Uint8Array(1024));
					signal?.addEventListener('abort', () => { stall.cancelled = true; body.error(signal?.reason); });
					stall.reached();
				}
			}));
		}
		if (path.endsWith('.wasm')) await vi.advanceTimersByTimeAsync(web.downloadMs);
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
	return { web, contexts, starter, grants, play };
}

test.each([[2, 3], [3, 2]])('v%i to v%i keeps a playable context across idle suspension', async (before, after) => {
	const { web, contexts, starter, grants, play } = browser(before);
	try {
		const first = await play('first');
		web.protocol = after;
		expect(await play('first', first.playId)).toBe(first);
		expect(contexts).toHaveLength(1);
		first.close();
		web.protocol = before;
		(await play('reuse')).close();
		web.protocol = after;
		(await play('fast')).close();
		web.downloadMs = 1150;
		(await play('slow')).close();
		await vi.advanceTimersByTimeAsync(1000);
		expect(contexts[0]!.state).toBe('suspended');
		web.downloadMs = 0;
		web.policy = 'pending';
		(await play('idle')).close();
		expect(contexts.map(c => c.state)).toEqual(['running', 'closed', 'closed', 'closed']);
		web.policy = 'allow';
		// A song plays on while its successor's grant is open, and after a refusal.
		web.protocol = before;
		const kept = await play('kept');
		web.protocol = after;
		const refused = new Error('refused');
		await expect(starter.start({ trackId: 'refused', playbackSessionId: 'tab' }, async (_, version) => {
			expect(version).toBe(after);
			expect([contexts[0]!.state, contexts[0]!.routes.length]).toEqual(['running', 1]);
			throw refused;
		})).rejects.toBe(refused);
		expect(kept.playback.state).toBe('playing');
		expect(contexts.map(c => c.state)).toEqual(['running', 'closed', 'closed', 'closed', 'closed']);
		kept.close();
		web.downloadMs = 1150;
		(await play('permitted')).close();
		expect(grants).toEqual([before, before, before, before, before, before, before, after]);
		expect(contexts.map(c => c.state)).toEqual(['closed', 'closed', 'closed', 'closed', 'closed', 'running']);
	} finally {
		starter.dispose();
	}
	await Promise.resolve();
	expect(contexts.every(c => c.state === 'closed' && !c.routes.length && !c.inputs.length)).toBe(true);
});

test.each<Stage>(['download', 'module', 'start'])('a newer engine that stalls at its %s leaves the next song on the current one', async (at) => {
	const { web, contexts, starter, grants, play } = browser(2);
	web.policy = 'allow';
	try {
		const current = await play('current');
		web.protocol = 3;
		const reached = new Promise<void>((resolve) => { web.stall = { at, reached: resolve }; });
		const stall = web.stall!;
		let started = false;
		const starting = play('next').then((next) => { started = true; return next; });
		await reached;
		expect(contexts).toHaveLength(2);
		const [playing, replacement] = contexts;
		await vi.advanceTimersByTimeAsync(1900);
		expect([started, current.playback.state, playing!.state, playing!.routes.length]).toEqual([false, 'playing', 'running', 1]);
		await vi.advanceTimersByTimeAsync(100);
		expect(started, 'the next song started within 2 seconds').toBe(true);
		const next = await starting;
		expect(grants).toEqual([2, 2]);
		expect(stall.cancelled).toBe(at === 'download' ? true : undefined);

		// The stalled step finishes after all: nothing of the replacement may come back.
		web.stall = undefined;
		stall.finish?.();
		await vi.advanceTimersByTimeAsync(10_000);
		expect([replacement!.state, replacement!.worklets, replacement!.inputs.length, replacement!.routes.length])
			.toEqual(['closed', at === 'start' ? 1 : 0, 0, 0]);
		expect([next.playback.state, playing!.state, playing!.routes.length]).toEqual(['playing', 'running', 1]);

		// A later song tries the upgrade again.
		await play('later');
		expect(grants).toEqual([2, 2, 3]);
		expect(contexts.map(c => c.state)).toEqual(['closed', 'closed', 'running']);
	} finally {
		starter.dispose();
	}
});
