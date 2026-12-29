import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const QUANTUM = 128;
const realImmediate = setImmediate;
const settle = () => new Promise((resolve) => realImmediate(resolve));

export class Host {
	now = 0;
	#timers = new Map();
	#ids = 0;
	#contexts = new Set();

	constructor(assets) {
		this.assets = assets;
		const host = this;
		Object.defineProperty(performance, 'now', { configurable: true, value: () => host.now });
		Date.now = () => 1_800_000_000_000 + Math.floor(host.now);
		globalThis.setTimeout = (run, ms = 0) => host.after(ms, () => void run());
		globalThis.clearTimeout = (id) => void host.#timers.delete(id);
		globalThis.fetch = async (url) => new Response(readFileSync(join(assets, String(url).split('/').at(-1))));
		globalThis.AudioWorkletProcessor = class {
			port = host.building.port;
		};
		globalThis.registerProcessor = (_, type) => (host.processor = type);
		globalThis.AudioContext = class extends Context {
			constructor(options) {
				super(host, options);
				host.#contexts.add(this);
			}
			async close() {
				host.#contexts.delete(this);
			}
		};
		globalThis.AudioWorkletNode = class {
			onprocessorerror = null;
			constructor(context, _, options) {
				const [page, worklet] = channel();
				this.port = page;
				host.building = { port: worklet };
				context.node = { processor: new host.processor(options), page, worklet, owner: this };
			}
			connect() {}
			disconnect() {}
		};
		for (const name of ['sampleRate', 'currentFrame', 'currentTime']) {
			Object.defineProperty(globalThis, name, { configurable: true, get: () => host.scope?.[name] ?? 0 });
		}
	}

	after(ms, run) {
		const id = ++this.#ids;
		this.#timers.set(id, { at: this.now + Math.max(0, ms), run });
		return id;
	}

	async tick() {
		const step = this.scope ? (QUANTUM * 1000) / this.scope.sampleRate : 3;
		this.now += step;
		for (;;) {
			let due = null;
			for (const [id, timer] of this.#timers) if (timer.at <= this.now && (!due || timer.at < due.at)) due = { id, ...timer };
			if (!due) break;
			this.#timers.delete(due.id);
			await due.run();
			await settle();
		}
		for (const context of this.#contexts) context.advance();
		await settle();
	}

	async run(ms) {
		const end = this.now + ms;
		while (this.now < end) await this.tick();
	}

	async until(promise, limitMs = 120_000) {
		let done = false;
		const finish = () => (done = true);
		promise.then(finish, finish);
		const end = this.now + limitMs;
		await settle();
		while (!done) {
			if (this.now > end) throw new Error(`nothing happened for ${limitMs} ms`);
			await this.tick();
		}
		return promise;
	}
}

function channel() {
	const make = () => ({ inbox: [], onmessage: null, flush() {
		for (const data of this.inbox.splice(0)) this.onmessage?.({ data });
	} });
	const [a, b] = [make(), make()];
	a.postMessage = (data, transfer = []) => b.inbox.push(structuredClone(data, { transfer }));
	b.postMessage = (data, transfer = []) => a.inbox.push(structuredClone(data, { transfer }));
	return [a, b];
}

class Context {
	state = 'suspended';
	destination = {};
	currentFrame = 0;
	recording = null;

	constructor(host, { sampleRate = 44100 } = {}) {
		this.sampleRate = sampleRate;
		host.scope = this;
		this.audioWorklet = { addModule: (url) => import(`${pathToFileURL(join(host.assets, String(url).split('/').at(-1)))}?v=${Math.random()}`) };
	}
	get currentTime() {
		return this.currentFrame / this.sampleRate;
	}
	createGain() {
		return { connect() {}, disconnect() {}, gain: { setTargetAtTime() {} } };
	}
	async resume() {
		this.state = 'running';
	}
	async suspend() {
		this.state = 'suspended';
	}
	record() {
		this.recording = { left: [], right: [] };
		return this.recording;
	}
	advance() {
		if (!this.node) return;
		const { processor, page, worklet } = this.node;
		worklet.flush();
		if (this.state === 'running') {
			const out = [new Float32Array(QUANTUM), new Float32Array(QUANTUM)];
			processor.process([], [out]);
			this.currentFrame += QUANTUM;
			this.recording?.left.push(out[0]);
			this.recording?.right.push(out[1]);
		}
		page.flush();
	}
}
