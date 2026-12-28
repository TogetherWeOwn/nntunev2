import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { createAudioGraph } from './audioGraph.js';
import { dbToGain } from './audioGraphMath.js';
import { createPlaybackPrefs, DEFAULT_PLAYBACK_PREFS, EQ_PRESETS, type PlaybackPrefs } from './playbackPrefs.js';

class Param {
	value = 0;
	targets: number[] = [];
	setTargetAtTime(value: number) { this.targets.push(value); }
	setValueAtTime(value: number) { this.value = value; }
	setValueCurveAtTime() {}
	linearRampToValueAtTime() {}
	cancelScheduledValues() {}
}
class Node {
	disconnected = 0;
	connections: Node[] = [];
	connect(to: Node) { this.connections.push(to); return to; }
	disconnect() { this.disconnected++; }
}
class Gain extends Node { gain = new Param(); }
class Band extends Node { type = ''; frequency = new Param(); Q = new Param(); gain = new Param(); }
class Limiter extends Node { threshold = new Param(); knee = new Param(); ratio = new Param(); attack = new Param(); release = new Param(); }
class Analyser extends Node {
	fftSize = 0;
	level = 0;
	getFloatTimeDomainData(into: Float32Array) { into.fill(this.level); }
}

class FakeContext extends EventTarget {
	state: 'running' | 'suspended' = 'running';
	currentTime = 0;
	destination = new Node();
	gains: Gain[] = [];
	bands: Band[] = [];
	analysers: Analyser[] = [];
	sources: { element: unknown; node: Node }[] = [];
	limiter = new Limiter();
	failSource = false;
	createGain() { const node = new Gain(); this.gains.push(node); return node; }
	createBiquadFilter() { const node = new Band(); this.bands.push(node); return node; }
	createDynamicsCompressor() { return this.limiter; }
	createAnalyser() { const node = new Analyser(); this.analysers.push(node); return node; }
	createMediaElementSource(element: unknown) {
		if (this.failSource) throw new DOMException('already connected', 'InvalidStateError');
		const node = new Node();
		this.sources.push({ element, node });
		return node;
	}
	resume = vi.fn(async () => { this.state = 'running'; });
	close = vi.fn(async () => {});
}

const track = (src = '/v1/plays/media/a', volume = 1) => ({ src, volume, muted: false, paused: false, ended: false, seeking: false, currentTime: 0 }) as unknown as HTMLAudioElement;

function setup(state: FakeContext['state'] = 'running', initial: PlaybackPrefs = DEFAULT_PLAYBACK_PREFS) {
	const context = new FakeContext();
	context.state = state;
	const storage = { getItem: () => JSON.stringify(initial), setItem: vi.fn() };
	const prefs = createPlaybackPrefs(() => storage);
	const graph = createAudioGraph(prefs, () => context as unknown as AudioContext);
	return { context, prefs, graph };
}

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal('location', { href: 'https://nntune.test/library', origin: 'https://nntune.test' });
});
afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

test('an element is only captured while the context is running, so a suspended one keeps its native sound', async () => {
	const { context, graph } = setup('suspended');
	context.resume.mockImplementationOnce(() => new Promise(() => {}));
	const audio = track();
	void graph.wake();
	expect(graph.connect(audio)).toBeUndefined();
	expect(context.sources).toEqual([]);
	context.state = 'running';
	expect(graph.connect(audio)).toBeDefined();
	expect(context.sources).toHaveLength(1);
});

test.each([
	['an unavailable AudioContext', () => undefined],
	['a constructor that throws', () => { throw new Error('blocked'); }]
])('%s leaves every element plain and never throws', async (_name, make) => {
	const graph = createAudioGraph(createPlaybackPrefs(() => null), make as () => AudioContext | undefined);
	await expect(graph.wake()).resolves.toBeUndefined();
	expect(graph.connect(track())).toBeUndefined();
});

test('a cross-origin stream or a refused capture is never routed into the graph', async () => {
	const { context, graph } = setup();
	await graph.wake();
	expect(graph.connect(track('https://cdn.example/a.flac'))).toBeUndefined();
	expect(context.sources).toEqual([]);
	context.failSource = true;
	expect(graph.connect(track())).toBeUndefined();
	expect(context.gains.slice(3).flatMap((node) => node.connections)).toEqual([]);
});

test('the equalizer follows the preference live and is a zero-gain bypass while off', async () => {
	const { context, prefs, graph } = setup();
	await graph.wake();
	const bands = [...context.bands];
	const applied = () => bands.map((band) => band.gain.targets.at(-1));
	expect(applied()).toEqual([0, 0, 0, 0, 0, 0]);
	prefs.update((p) => ({ ...p, eq: { enabled: true, preset: 'rock', gains: EQ_PRESETS.rock.gains } }));
	expect(applied()).toEqual([...EQ_PRESETS.rock.gains]);
	prefs.update((p) => ({ ...p, eq: { ...p.eq, enabled: false } }));
	expect(applied()).toEqual([0, 0, 0, 0, 0, 0]);
	expect(context.bands).toEqual(bands);
	const trim = context.gains[1]!.gain;
	expect(context.limiter.ratio.value).toBe(20);
	expect(trim.value).toBeCloseTo(dbToGain(-1.71), 3);
	prefs.update((p) => ({ ...p, normalise: false }));
	expect([context.limiter.ratio.value, trim.value]).toEqual([1, 1]);
});

test('measuring a quiet track raises its level, divides out the element volume, and stops with normalise off', async () => {
	const { context, prefs, graph } = setup();
	await graph.wake();
	const audio = track('/v1/plays/media/q', 0.5);
	const channel = graph.connect(audio)!;
	const level = context.gains.at(-2)!, analyser = context.analysers.at(-1)!;
	analyser.level = 10 ** (-26 / 20);
	for (let i = 1; i <= 80; i++) {
		(audio as { currentTime: number }).currentTime = i * 0.1;
		vi.advanceTimersByTime(100);
	}
	expect(10 * Math.log10(level.gain.targets.at(-1)! ** 2)).toBeCloseTo(4, 0);
	prefs.update((p) => ({ ...p, normalise: false }));
	expect(level.gain.targets.at(-1)).toBe(1);
	channel.disconnect();
});

test('a hundred tracks leave no nodes or timers behind', async () => {
	const { context, graph } = setup();
	await graph.wake();
	for (let i = 0; i < 100; i++) graph.connect(track(`/v1/plays/media/${i}`))!.disconnect();
	const perTrack = [...context.gains.slice(3), ...context.analysers, ...context.sources.map(({ node }) => node)];
	expect(perTrack).toHaveLength(400);
	expect(perTrack.every((node) => node.disconnected > 0)).toBe(true);
	expect(vi.getTimerCount()).toBe(0);
});

test('a new track starts from the gain the previous one reached', async () => {
	const { context, graph } = setup();
	await graph.wake();
	const first = track('/v1/plays/media/a');
	graph.connect(first);
	context.analysers.at(-1)!.level = 10 ** (-28 / 20);
	for (let i = 1; i <= 60; i++) {
		(first as { currentTime: number }).currentTime = i * 0.1;
		vi.advanceTimersByTime(100);
	}
	const reached = context.gains.at(-2)!.gain.targets.at(-1)!;
	expect(reached).toBeGreaterThan(2);
	graph.connect(track('/v1/plays/media/b'));
	expect(context.gains.at(-2)!.gain.value).toBeCloseTo(reached, 6);
});

test('mono mixes both ears into one signal at the end of the shared chain, and off leaves it a pass-through', () => {
	const context = new FakeContext();
	const listeners = new Set<(on: boolean) => void>();
	let on = true;
	const mono = { get: () => on, subscribe: (run: (on: boolean) => void) => (listeners.add(run), () => void listeners.delete(run)) };
	const storage = { getItem: () => JSON.stringify(DEFAULT_PLAYBACK_PREFS), setItem: vi.fn() };
	const graph = createAudioGraph(createPlaybackPrefs(() => storage), () => context as unknown as AudioContext, mono);
	void graph.wake();
	const mix = context.gains.find((node) => node.connections.includes(context.destination));
	expect(mix).toMatchObject({ channelCount: 1, channelCountMode: 'explicit', channelInterpretation: 'speakers' });

	on = false;
	for (const run of listeners) run(false);
	expect(mix).toMatchObject({ channelCount: 2, channelCountMode: 'max' });

	graph.destroy();
	expect(listeners.size).toBe(0);
});

const safari = 'AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Safari/605.1.15';
test.each([
	['Linux x86_64', safari, false],
	['MacIntel', safari, true],
	['Linux x86_64', 'AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36', true],
	['iPhone', 'iPhone AppleWebKit/605.1.15 Version/18.0 Mobile/15E148 Safari/604.1', false]
] as const)('capture on %s with %s respects native playback requirements', async (platform, userAgent, capture) => {
	vi.stubGlobal('navigator', { platform, userAgent, maxTouchPoints: 0 });
	vi.stubGlobal('AudioContext', FakeContext);
	const graph = createAudioGraph(createPlaybackPrefs(() => null));
	await graph.wake();
	expect(!!graph.connect(track())).toBe(capture);
	graph.destroy();
});
