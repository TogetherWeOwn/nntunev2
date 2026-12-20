import { EngineError, faultCode } from './errors.js';
import { WorkletLink } from './link.js';
import { Playback } from './playback.js';
import type { EnginePlayback, PlayerEngine, PieceFetch } from './types.js';

export const DEFAULT_ASSET_BASE = '/player-engine/';
const IDLE_SUSPEND_MS = 1000;

interface Manifest {
	wasm: string;
	worklet: string;
	protocol: number;
	sha256: string;
}

export interface LoadOptions {
	context?: AudioContext;
	assetBase?: string;
}

const modulesAdded = new WeakSet<BaseAudioContext>();
const encoder = new TextEncoder();

const hex = (bytes: Uint8Array) => Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');

function unhex(text: string): Uint8Array | null {
	if (!/^(?:[0-9a-f]{2})+$/.test(text)) return null;
	return Uint8Array.from(text.match(/../g) ?? [], (pair) => parseInt(pair, 16));
}

async function fetchChecked(url: string, init?: RequestInit): Promise<Response> {
	const response = await fetch(url, init);
	if (!response.ok) throw new EngineError('wasm_failed', `${url}: ${response.status}`);
	return response;
}

async function loadManifest(base: string): Promise<Manifest> {
	const manifest = (await (await fetchChecked(`${base}manifest.json`, { cache: 'no-cache' })).json()) as Partial<Manifest>;
	if (
		typeof manifest.wasm !== 'string' ||
		typeof manifest.worklet !== 'string' ||
		typeof manifest.protocol !== 'number' ||
		typeof manifest.sha256 !== 'string' ||
		!/^engine[\w.-]+$/.test(manifest.wasm) ||
		!/^engine[\w.-]+$/.test(manifest.worklet)
	) {
		throw new EngineError('wasm_failed', 'bad engine manifest');
	}
	return manifest as Manifest;
}

async function sha256Hex(bytes: ArrayBuffer): Promise<string> {
	return hex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)));
}

function supported(): boolean {
	return (
		typeof WebAssembly === 'object' &&
		typeof AudioContext === 'function' &&
		typeof AudioWorkletNode === 'function' &&
		typeof crypto?.subtle?.digest === 'function'
	);
}

/** Start the worklet with the compiled module; a browser that cannot clone a module into a worklet gets the bytes instead. */
async function spawn(context: AudioContext, module: WebAssembly.Module, bytes: ArrayBuffer): Promise<{ node: AudioWorkletNode; link: WorkletLink; protocol: number; transport: 'module' | 'bytes' }> {
	const attempts: Array<['module' | 'bytes', () => Record<string, unknown>]> = [['module', () => ({ module })], ['bytes', () => ({ bytes: bytes.slice(0) })]];
	let last: unknown;
	for (const [transport, processorOptions] of attempts) {
		let node: AudioWorkletNode | undefined;
		try {
			node = new AudioWorkletNode(context, 'nntune-engine', { numberOfInputs: 0, numberOfOutputs: 1, outputChannelCount: [2], processorOptions: processorOptions() });
			const link = new WorkletLink(node);
			return { node, link, protocol: await link.started(), transport };
		} catch (error) {
			node?.disconnect();
			last = error;
		}
	}
	throw new EngineError('worklet_failed', undefined, { cause: last });
}

export class EngineClient implements PlayerEngine {
	readonly context: AudioContext;
	readonly output: AudioNode;
	readonly protocol: number;
	readonly transport: 'module' | 'bytes';
	private active: Playback | null = null;
	private sessions = 0;
	private idleTimer: ReturnType<typeof setTimeout> | undefined;

	private constructor(
		context: AudioContext,
		private readonly ownsContext: boolean,
		private readonly node: AudioWorkletNode,
		private readonly link: WorkletLink,
		private readonly volume: GainNode,
		protocol: number,
		transport: 'module' | 'bytes'
	) {
		this.context = context;
		this.output = volume;
		this.protocol = protocol;
		this.transport = transport;
	}

	static async load(options: LoadOptions = {}): Promise<EngineClient> {
		if (!supported()) throw new EngineError('unsupported');
		const base = options.assetBase ?? DEFAULT_ASSET_BASE;
		const ownsContext = !options.context;
		const context = options.context ?? new AudioContext({ latencyHint: 'playback' });
		try {
			const manifest = await loadManifest(base);
			const wasmTask = (async () => {
				const bytes = await (await fetchChecked(`${base}${manifest.wasm}`)).arrayBuffer();
				const [digest, module] = await Promise.all([
					sha256Hex(bytes),
					WebAssembly.compile(bytes).catch((cause) => {
						throw new EngineError('wasm_failed', undefined, { cause });
					})
				]);
				if (digest !== manifest.sha256) throw new EngineError('wasm_failed', 'engine hash mismatch');
				return { bytes, module };
			})();
			const workletTask = modulesAdded.has(context)
				? Promise.resolve()
				: context.audioWorklet.addModule(`${base}${manifest.worklet}`).then(
					() => { modulesAdded.add(context); },
					(cause) => { throw new EngineError('worklet_failed', undefined, { cause }); }
				);
			const [wasmResult, workletResult] = await Promise.allSettled([wasmTask, workletTask]);
			if (wasmResult.status === 'rejected') throw wasmResult.reason;
			if (workletResult.status === 'rejected') throw workletResult.reason;
			const { bytes, module } = wasmResult.value;
			const { node, link, protocol, transport } = await spawn(context, module, bytes);
			if (protocol !== manifest.protocol) throw new EngineError('wasm_failed', 'manifest protocol differs from the engine');
			const volume = context.createGain();
			node.connect(volume);
			return new EngineClient(context, ownsContext, node, link, volume, protocol, transport);
		} catch (error) {
			if (ownsContext) void context.close();
			throw error instanceof EngineError ? error : new EngineError('wasm_failed', undefined, { cause: error });
		}
	}

	async begin(): Promise<{ clientPub: string }> {
		const seed = crypto.getRandomValues(new Uint8Array(32));
		const reply = await this.link.call({ type: 'begin', seed: seed.buffer }, [seed.buffer]);
		const pub = reply.pub ? new Uint8Array(reply.pub) : null;
		if (!pub || pub.length !== 65) throw new EngineError('auth', 'engine could not make a key');
		return { clientPub: hex(pub) };
	}

	async open(args: { trackId: string; playId: string; serverPub: string; durationMs: number; fetchPiece: PieceFetch; protocol?: number }): Promise<EnginePlayback> {
		if (args.protocol !== undefined && args.protocol !== this.protocol) throw new EngineError('unsupported', `protocol ${args.protocol}`);
		const serverPub = unhex(args.serverPub);
		if (!serverPub || serverPub.length !== 65 || !Number.isFinite(args.durationMs) || args.durationMs <= 0) throw new EngineError('auth', 'bad play parameters');
		this.active?.close();
		this.active = null;
		const session = ++this.sessions;
		const reply = await this.link.call({
			type: 'open',
			session,
			playId: encoder.encode(args.playId),
			trackId: encoder.encode(args.trackId),
			serverPub,
			durationMs: args.durationMs
		});
		if (session !== this.sessions) throw new EngineError('superseded');
		const code = faultCode(reply.code ?? 0);
		if (code) throw new EngineError(code);
		const playback = new Playback({
			playId: args.playId,
			session,
			durationMs: args.durationMs,
			fetchPiece: args.fetchPiece,
			link: this.link,
			context: this.context,
			setVolume: (v) => this.volume.gain.setTargetAtTime(v, this.context.currentTime, 0.01),
			idle: (resting) => this.idle(playback, resting)
		});
		this.active = playback;
		this.idle(playback, false);
		try {
			await playback.start();
		} catch (error) {
			playback.close();
			throw error;
		}
		return playback;
	}

	private idle(from: Playback, resting: boolean): void {
		if (from !== this.active) return;
		if (!resting) {
			clearTimeout(this.idleTimer);
			this.idleTimer = undefined;
			return;
		}
		this.idleTimer ??= setTimeout(() => {
			this.idleTimer = undefined;
			void Promise.resolve().then(() => this.context.suspend()).catch(() => {});
		}, IDLE_SUSPEND_MS);
	}

	dispose(): void {
		this.active?.close();
		this.active = null;
		clearTimeout(this.idleTimer);
		this.node.disconnect();
		this.volume.disconnect();
		if (this.ownsContext) void this.context.close();
	}
}
