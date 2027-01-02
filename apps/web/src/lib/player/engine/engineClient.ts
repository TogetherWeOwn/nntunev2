import { EngineError, faultCode } from './errors.js';
import { WorkletLink } from './link.js';
import { Playback } from './playback.js';
import type { EnginePlayback, PlayerEngine, PieceFetch } from './types.js';

export const DEFAULT_ASSET_BASE = '/player-engine/';
const IDLE_SUSPEND_MS = 1000;
// The wait can be silence between two songs. A connection that can stream FLAC (about 1 Mbit/s) fetches the 165 KB engine in 1.3 s.
const UPGRADE_LIMIT_MS = 2000;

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

/** Wait for `step`, but only until `signal` aborts: the browser cannot cancel a worklet that is loading or starting. */
function within<T>(signal: AbortSignal | undefined, step: Promise<T>): Promise<T> {
	if (!signal) return step;
	return new Promise((resolve, reject) => {
		const stop = () => reject(signal.reason);
		if (signal.aborted) stop();
		signal.addEventListener('abort', stop, { once: true });
		void step.then(resolve, reject).finally(() => signal.removeEventListener('abort', stop));
	});
}

async function fetchChecked(url: string, init?: RequestInit): Promise<Response> {
	const response = await fetch(url, init);
	if (!response.ok) throw new EngineError('wasm_failed', `${url}: ${response.status}`);
	return response;
}

async function loadManifest(base: string, signal?: AbortSignal): Promise<Manifest> {
	const options = { cache: 'no-cache' as const, signal };
	const current = await fetch(`${base}current.json`, options);
	// The last web release before negotiation only serves manifest.json.
	const response = current.status === 404 ? await fetchChecked(`${base}manifest.json`, options) : current;
	if (!response.ok) throw new EngineError('wasm_failed', 'engine manifest unavailable');
	const manifest = await response.json() as Partial<Manifest>;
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

async function loadWasm(base: string, manifest: Manifest, signal?: AbortSignal): Promise<{ bytes: ArrayBuffer; module: WebAssembly.Module }> {
	const bytes = await within(signal, fetchChecked(`${base}${manifest.wasm}`, { signal }).then((response) => response.arrayBuffer()));
	if ((await sha256Hex(bytes)) !== manifest.sha256) throw new EngineError('wasm_failed', 'engine hash mismatch');
	const module = await within(signal, WebAssembly.compile(bytes)).catch((cause) => {
		throw new EngineError('wasm_failed', undefined, { cause });
	});
	return { bytes, module };
}

async function addWorklet(context: AudioContext, url: string, signal?: AbortSignal): Promise<void> {
	if (modulesAdded.has(context)) return;
	await within(signal, context.audioWorklet.addModule(url)).catch((cause) => {
		throw new EngineError('worklet_failed', undefined, { cause });
	});
	modulesAdded.add(context);
}

/** Start the worklet with the compiled module; a browser that cannot clone a module into a worklet gets the bytes instead. */
async function spawn(context: AudioContext, module: WebAssembly.Module, bytes: ArrayBuffer, signal?: AbortSignal): Promise<{ node: AudioWorkletNode; link: WorkletLink; protocol: number; transport: 'module' | 'bytes' }> {
	const attempts: Array<['module' | 'bytes', Record<string, unknown>]> = [['module', { module }], ['bytes', { bytes: bytes.slice(0) }]];
	let last: unknown;
	for (const [transport, processorOptions] of attempts) {
		let node: AudioWorkletNode | undefined;
		try {
			node = new AudioWorkletNode(context, 'nntune-engine', { numberOfInputs: 0, numberOfOutputs: 1, outputChannelCount: [2], processorOptions });
			const link = new WorkletLink(node);
			return { node, link, protocol: await within(signal, link.started()), transport };
		} catch (error) {
			node?.disconnect();
			if (signal?.aborted) throw error;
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
	private displaced: Playback | null = null;
	private sessions = 0;
	private idleTimer: ReturnType<typeof setTimeout> | undefined;

	private constructor(
		context: AudioContext,
		private readonly ownsContext: boolean,
		private readonly base: string,
		private readonly manifest: Manifest,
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

	static async load(options: LoadOptions = {}, update?: Manifest, signal?: AbortSignal): Promise<EngineClient> {
		if (!supported()) throw new EngineError('unsupported');
		const base = options.assetBase ?? DEFAULT_ASSET_BASE;
		const ownsContext = !options.context;
		const context = options.context ?? new AudioContext({ latencyHint: 'playback' });
		try {
			const manifest = update ?? await loadManifest(base);
			const [{ bytes, module }] = await Promise.all([
				loadWasm(base, manifest, signal),
				addWorklet(context, `${base}${manifest.worklet}`, signal)
			]);
			const { node, link, protocol, transport } = await spawn(context, module, bytes, signal);
			if (protocol !== manifest.protocol) throw new EngineError('wasm_failed', 'manifest protocol differs from the engine');
			const volume = context.createGain();
			node.connect(volume);
			return new EngineClient(context, ownsContext, base, manifest, node, link, volume, protocol, transport);
		} catch (error) {
			if (ownsContext) void context.close();
			throw error instanceof EngineError ? error : new EngineError('wasm_failed', undefined, { cause: error });
		}
	}

	/** A newer engine that is ready to play, or this one when there is none or it takes too long. */
	async forNextTrack(): Promise<EngineClient> {
		const limit = new AbortController();
		const timer = setTimeout(() => limit.abort(), UPGRADE_LIMIT_MS);
		try {
			const next = await loadManifest(this.base, AbortSignal.timeout(1500));
			if (next.wasm === this.manifest.wasm && next.worklet === this.manifest.worklet) return this;
			// The unlocked context can suspend before or during the download.
			// Retire it only once the replacement has actually started.
			const replacement = await EngineClient.load({ assetBase: this.base }, next, limit.signal);
			let timeout: ReturnType<typeof setTimeout> | undefined;
			let ready = false;
			try {
				await Promise.race([
					within(limit.signal, replacement.context.resume()),
					new Promise<void>((resolve) => { timeout = setTimeout(resolve, 500); })
				]);
				ready = replacement.context.state === 'running';
			} finally {
				clearTimeout(timeout);
				if (!ready) replacement.dispose();
			}
			return ready ? replacement : this;
		} catch {
			return this;
		} finally {
			clearTimeout(timer);
		}
	}

	async begin(): Promise<{ clientPub: string }> {
		const seed = crypto.getRandomValues(new Uint8Array(32));
		const reply = await this.link.call({ type: 'begin', seed: seed.buffer }, [seed.buffer]);
		const pub = reply.pub ? new Uint8Array(reply.pub) : null;
		if (!pub || pub.length !== 65) throw new EngineError('auth', 'engine could not make a key');
		return { clientPub: hex(pub) };
	}

	async open(args: { trackId: string; playId: string; serverPub: string; durationMs: number; fetchPiece: PieceFetch; shortPieces?: boolean; protocol?: number }): Promise<EnginePlayback> {
		if (args.protocol !== undefined && args.protocol !== this.protocol) throw new EngineError('unsupported', `protocol ${args.protocol}`);
		const serverPub = unhex(args.serverPub);
		if (!serverPub || serverPub.length !== 65 || !Number.isFinite(args.durationMs) || args.durationMs <= 0) throw new EngineError('auth', 'bad play parameters');
		this.displaced ??= this.active;
		this.displaced?.dispatchEvent(new CustomEvent('renewing', { detail: args.playId }));
		this.active?.close();
		this.active = null;
		const session = ++this.sessions;
		try {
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
				shortPieces: args.shortPieces === true,
				link: this.link,
				context: this.context,
				setVolume: (v) => this.volume.gain.setTargetAtTime(v, this.context.currentTime, 0.01),
				idle: (resting) => this.idle(playback, resting)
			});
			this.active = playback;
			this.idle(playback, false);
			await playback.start();
			if (session !== this.sessions) throw new EngineError('superseded');
			this.displaced = null;
			return playback;
		} catch (error) {
			if (session === this.sessions) this.closePlayback();
			throw error;
		}
	}

	private closePlayback(): void {
		this.active?.close();
		this.active = null;
		const displaced = this.displaced;
		this.displaced = null;
		displaced?.dispatchEvent(new Event('renewalfailed'));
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
		this.sessions++;
		this.closePlayback();
		clearTimeout(this.idleTimer);
		this.node.disconnect();
		this.volume.disconnect();
		if (this.ownsContext) void this.context.close();
	}
}
