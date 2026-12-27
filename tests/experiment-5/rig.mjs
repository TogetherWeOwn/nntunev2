import { createDecipheriv, createHash, createHmac } from 'node:crypto';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:https';
import { createRequire, registerHooks } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';

const require = createRequire(import.meta.url);
const repo = path => fileURLToPath(new URL(`../../${path}`, import.meta.url));
const sockets = pathToFileURL(repo('workers/stream/tests/fixtures/s3_fixture_sockets.cjs')).href;
registerHooks({
	resolve(specifier, context, next) {
		if (specifier === 'cloudflare:sockets') return { url: sockets, shortCircuit: true };
		if (specifier.startsWith('.') && context.parentURL?.endsWith('.ts')) return next(specifier.replace(/\.js$/, '.ts'), context);
		return next(specifier, context);
	},
});

const GRANT_KEY = 'fixture-only-play-grant-key-material';
const CUSTODY_KEY = 'fixture-only-transport-authentication-key';
const EPOCH = 42, HEADER = 48, SEALED_CHUNK = 65_552;
const QUANTUM = 128, FADE_IN_SECONDS = 0.006;
const mac = (key, value) => createHmac('sha256', key).update(value).digest();
export const sha256 = value => createHash('sha256').update(value).digest('hex');

const real = { setTimeout: globalThis.setTimeout, setImmediate: globalThis.setImmediate };
const turn = () => new Promise(resolve => real.setImmediate(resolve));

/** Time moves only while no request is open, so a busy host cannot change a result. */
export class Clock {
	now = Date.parse('2026-01-01T00:00:00Z');
	contexts = new Set();
	requests = new Set();
	stirred = false;
	#timers = new Map();
	#ids = 0;

	install() {
		const clock = this;
		globalThis.Date = class extends Date {
			constructor(...args) { super(...(args.length ? args : [clock.now])); }
			static now() { return Math.floor(clock.now); }
		};
		globalThis.setTimeout = (run, ms = 0, ...args) => {
			const id = ++this.#ids;
			const arm = () => { this.#timers.set(id, { at: this.now + Math.max(1, ms), run: () => run(...args) }); };
			arm();
			// Node's fetch wants a timer object and the Worker wants a number.
			const timer = { ref: () => timer, unref: () => timer, refresh: () => (arm(), timer), [Symbol.toPrimitive]: () => id };
			return timer;
		};
		globalThis.clearTimeout = timer => { this.#timers.delete(Number(timer)); };
	}

	request(promise) {
		const settled = promise.then(() => {}, () => {}).then(() => { this.requests.delete(settled); });
		this.requests.add(settled);
		return promise;
	}

	async #requestsDone() {
		do {
			this.stirred = false;
			await turn();
			if (this.requests.size) await Promise.race(this.requests);
		} while (this.stirred || this.requests.size);
	}

	async until(done, limitMs) {
		const stop = this.now + limitMs;
		await this.#requestsDone();
		while (!done()) {
			if (this.now >= stop) throw new Error(`nothing after ${limitMs} ms of playing time`);
			const [first] = this.contexts;
			this.now += QUANTUM * 1000 / (first?.sampleRate ?? 44_100);
			for (const [id, timer] of this.#timers) {
				if (timer.at > this.now) continue;
				this.#timers.delete(id);
				this.stirred = true;
				timer.run();
			}
			for (const context of this.contexts) context.render();
			if (this.stirred) await this.#requestsDone();
		}
	}
}

function port(clock) {
	const ends = [{}, {}];
	ends.forEach((end, i) => {
		end.postMessage = (message, transfer = []) => {
			const data = message.module || message.bytes?.detached ? message : structuredClone(message, { transfer });
			clock.stirred = true;
			queueMicrotask(() => ends[1 - i].onmessage?.({ data }));
		};
	});
	return ends;
}

export function installAudio(clock) {
	globalThis.AudioContext = class AudioContext {
		state = 'running';
		currentFrame = 0;
		processors = {};
		audioWorklet = { addModule: async url => {
			const text = await (await fetch(url)).text();
			const context = this;
			const scope = {
				AudioWorkletProcessor: class { port = context.nextPort; },
				registerProcessor: (name, processor) => { this.processors[name] = processor; },
				get sampleRate() { return context.sampleRate; },
				get currentFrame() { return context.currentFrame; },
				get currentTime() { return context.currentTime; },
			};
			// The engine is a module; its one `import.meta` is a default that this load never reaches.
			new Function('scope', `with (scope) (() => { 'use strict'; ${text.replace('import.meta.url', '""')} })()`)(scope);
		} };
		constructor(sampleRate, expected) {
			Object.assign(this, { sampleRate, expected, heard: createHash('sha256'), started: false, played: 0, wrong: 0, waits: 0 });
			clock.contexts.add(this);
		}
		get currentTime() { return this.currentFrame / this.sampleRate; }
		createGain() { return { gain: { setTargetAtTime() {} }, connect() {}, disconnect() {} }; }
		async resume() { this.state = 'running'; }
		async suspend() { this.state = 'suspended'; }
		async close() { clock.contexts.delete(this); }
		render() {
			if (!this.processor || this.state !== 'running') return;
			const left = new Float32Array(QUANTUM), right = new Float32Array(QUANTUM);
			this.processor.process([], [[left, right]]);
			this.currentFrame += QUANTUM;
			this.started ||= left.some(Boolean);
			if (!this.started) return;
			this.heard.update(left).update(right);
			const { samples, bits, rate } = this.expected, fadeIn = rate * FADE_IN_SECONDS, scale = 2 ** (bits - 1);
			for (let i = 0; i < QUANTUM && this.played * 2 < samples.length; i++, this.played++) {
				if (this.played < fadeIn) continue;
				if (Math.abs(left[i] - samples[2 * this.played] / scale) > 1e-6 || Math.abs(right[i] - samples[2 * this.played + 1] / scale) > 1e-6) this.wrong++;
			}
		}
	};
	globalThis.AudioWorkletNode = class AudioWorkletNode {
		constructor(context, name, { processorOptions }) {
			[this.port, context.nextPort] = port(clock);
			context.processor = new context.processors[name]({ processorOptions });
		}
		connect() {}
		disconnect() {}
	};
}

export async function startOrigin(media) {
	const origin = { reads: [], fault: () => undefined, serving: undefined };
	const objects = new Map();
	for (const { custody, dir } of media) {
		objects.set(custody.key, { bytes: readFileSync(`${dir}/sealed.bin`), version: custody.media_version });
		const map = Buffer.from(custody.map_id).toString('hex');
		custody.page_versions.forEach((version, n) => {
			const index = n.toString(16).padStart(8, '0');
			objects.set(`${custody.key.replace('media/', 'media-digests/')}/${map}/${index}`, { bytes: readFileSync(`${dir}/page-${index}.bin`), version });
		});
	}
	const server = createServer({ key: readFileSync(process.env.S3_FIXTURE_KEY), cert: readFileSync(process.env.NODE_EXTRA_CA_CERTS) }, (req, res) => {
		const url = new URL(req.url, 'https://origin');
		if (url.pathname.startsWith('/player-engine/')) return void res.end(readFileSync(repo(`apps/web/static${url.pathname}`)));
		const key = decodeURIComponent(url.pathname).replace('/fixture-media/', ''), object = objects.get(key);
		if (req.method !== 'GET' || !object || url.searchParams.get('versionId') !== object.version || !/^AWS4-HMAC-SHA256 /.test(req.headers.authorization ?? '')) {
			return void res.writeHead(403, { 'content-length': 0 }).end();
		}
		const range = /^bytes=(\d+)-(\d+)$/.exec(req.headers.range ?? '');
		const [start, end] = range ? [Number(range[1]), Number(range[2]) + 1] : [0, object.bytes.length];
		const read = { ...origin.serving, kind: range ? 'media' : 'page', key, start, end, sent: end - start };
		origin.reads.push(read);
		const fault = origin.fault(read);
		if (fault === 'unavailable') {
			read.sent = 0;
			return void res.writeHead(503, { 'content-length': 0 }).end();
		}
		let body = object.bytes.subarray(start, end);
		if (fault?.corruptAt !== undefined) {
			body = Buffer.from(body);
			body[(body.length + fault.corruptAt) % body.length] ^= 1;
		}
		res.writeHead(range ? 206 : 200, { 'content-length': body.length, 'x-amz-version-id': object.version,
			...(range && { 'content-range': `bytes ${start}-${end - 1}/${object.bytes.length}` }) });
		if (fault === 'cut') {
			read.sent = Math.floor(body.length / 2);
			return void res.write(body.subarray(0, read.sent), () => res.destroy());
		}
		res.end(body);
	});
	server.keepAliveTimeout = 60_000;
	server.listen(0, '127.0.0.1');
	await once(server, 'listening');
	origin.url = `https://127.0.0.1:${server.address().port}`;
	origin.close = () => { server.closeAllConnections(); server.close(); };
	return origin;
}

function isolate(workerJs) {
	delete require.cache[require.resolve(workerJs)];
	return require(workerJs);
}

export class Stream {
	#plays = new Map();
	#pools = new Map();
	#keys = new Map();
	#env;

	constructor(workerJs, origin, vars = {}) {
		this.isolates = [isolate(workerJs)];
		this.addIsolate = () => this.isolates.push(isolate(workerJs));
		const plays = this.#plays, pools = this.#pools, keys = this.#keys, { NntpPool } = isolate(workerJs);
		class Fetcher {
			async fetch(req) {
				const { pathname } = new URL(req.url), play = plays.get(await req.text());
				if (!play) return new Response(null, { status: 404 });
				if (pathname.endsWith('/lease')) return new Response(null, { status: 204 });
				return Response.json(play.snapshot, { headers: { 'x-nntune-lease-slot': '0', 'x-nntune-track-duration-ms': String(play.durationMs) } });
			}
		}
		class DurableObjectNamespace {
			idFromName(name) { return { name }; }
			get({ name }) {
				if (!pools.has(name)) {
					const stored = new Map();
					let alarm = null;
					pools.set(name, new NntpPool({ id: { name }, storage: {
						get: async key => structuredClone(stored.get(key)),
						put: async (key, value) => { stored.set(key, structuredClone(value)); },
						delete: async key => stored.delete(key),
						getAlarm: async () => alarm,
						setAlarm: async date => { alarm = +date; },
					} }, { PLAY_GRANT_SECRET: GRANT_KEY }));
				}
				return { fetch: async req => {
					const ask = req.url.endsWith('/piece') && await req.clone().json();
					const reply = await pools.get(name).fetch(req);
					if (ask && reply.status === 200) keys.set(`${ask.play_id}/${ask.n}`, (await reply.clone().json()).piece_key);
					return reply;
				} };
			}
		}
		this.#env = {
			API: new Fetcher(),
			NNTP_POOL: new DurableObjectNamespace(),
			PLAY_GRANT_SECRET: GRANT_KEY,
			PRIVATE_PLAYBACK_ENABLED: 'true',
			PRIVATE_PLAYBACK_S3_CONFIGURATION: '00000000-0000-4000-8000-000000000005',
			PRIVATE_PLAYBACK_S3_BUCKET: 'fixture-media',
			PRIVATE_PLAYBACK_S3_ENDPOINT: origin.url,
			PRIVATE_PLAYBACK_S3_REGION: 'fixture-1',
			PRIVATE_PLAYBACK_ROOT_VERSION: '00000000-0000-4000-8000-000000000007',
			PRIVATE_PLAYBACK_ROOT_KEY: '07'.repeat(32),
			PRIVATE_PLAYBACK_CUSTODY_SECRET: CUSTODY_KEY,
			PRIVATE_PLAYBACK_S3_ACCESS_KEY_ID: 'FixtureAccess',
			PRIVATE_PLAYBACK_S3_SECRET_ACCESS_KEY: 'fixture-reader-signing-material',
			...vars,
		};
	}

	async #fetch(url, init, at = 0) {
		const pending = [];
		const response = await this.isolates[at].fetch(new Request(url, init), this.#env, { waitUntil: promise => pending.push(promise) });
		const bytes = await response.arrayBuffer();
		await Promise.all(pending);
		return { status: response.status, headers: response.headers, bytes };
	}

	async open({ custody, durationMs }, { user, playId, clientPub }) {
		const track = Buffer.from(custody.catalogue_reference).toString('hex').replace(/^(.{8})(.{4})(.{4})(.{4})/, '$1-$2-$3-$4-');
		const expires = Math.floor(Date.now() / 1000) + Math.min(900, Math.ceil(durationMs / 1000) + 120);
		const digest = Buffer.from(custody.plaintext_sha256).toString('hex');
		const payload = Buffer.from([user, track, playId, EPOCH, expires, digest].join('|')).toString('base64url');
		const bearer = `v4.${payload}.${mac(GRANT_KEY, `v4.${payload}`).toString('base64url')}`;
		this.#plays.set(bearer, { durationMs, snapshot: { ...custody, bearer_sha256: [...Buffer.from(sha256(bearer), 'hex')], usable_until_unix: expires } });
		const body = JSON.stringify({ user_id: user, play_id: playId, epoch: EPOCH, track_id: track, client_pub: clientPub, expires_at: expires });
		const reply = await this.#fetch('https://nntune-stream/internal/play-open', { method: 'POST', body,
			headers: { authorization: `PlaybackCustody ${mac(CUSTODY_KEY, `/internal/play-open\n${body}`).toString('hex')}` } });
		if (reply.status !== 200) throw new Error(`play-open answered ${reply.status}`);
		return { track, bearer, playId, serverPub: JSON.parse(Buffer.from(reply.bytes)).server_pub };
	}

	piece({ track, bearer }, n, at) {
		return this.#fetch(`https://nntune-stream/piece/${track}/${n}`, { headers: { authorization: `Bearer ${bearer}` } }, at);
	}

	unseal({ playId }, n, sealed) {
		const bytes = Buffer.from(sealed), head = bytes.subarray(0, 39 + playId.length), body = bytes.subarray(head.length), opened = [];
		const key = Buffer.from(this.#keys.get(`${playId}/${n}`), 'hex');
		for (let i = 0; i * 16_400 < body.length; i++) {
			const chunk = body.subarray(i * 16_400, (i + 1) * 16_400), iv = Buffer.alloc(12), tail = Buffer.alloc(5);
			iv.writeUInt32BE(i, 8);
			tail.writeUInt32BE(i);
			tail[4] = (i + 1) * 16_400 >= body.length ? 1 : 0;
			const open = createDecipheriv('aes-256-gcm', key, iv).setAAD(Buffer.concat([head, tail])).setAuthTag(chunk.subarray(-16));
			opened.push(open.update(chunk.subarray(0, -16)), open.final());
		}
		return Buffer.concat(opened);
	}
}

export function countReads(reads) {
	const seen = new Map();
	const total = { getsMedia: 0, getsPage: 0, bytes: 0, chunkReads: 0, chunkRepeats: 0, pageReads: 0, pageRepeats: 0, repeatBytes: 0 };
	for (const { kind, key, start, sent, listener = '' } of reads) {
		total[kind === 'media' ? 'getsMedia' : 'getsPage']++;
		total.bytes += sent;
		if (!sent) continue;
		const unit = kind === 'media' ? SEALED_CHUNK : Infinity;
		for (let at = start; at < start + sent;) {
			const index = kind === 'media' ? Math.max(0, Math.floor((at - HEADER) / unit)) : 0;
			const next = Math.min(start + sent, kind === 'media' ? HEADER + (index + 1) * unit : Infinity);
			const id = `${listener}/${key}#${index}`, before = seen.get(id), name = kind === 'media' ? 'chunk' : 'page';
			seen.set(id, Math.max(before ?? 0, next));
			total[`${name}Reads`]++;
			if (before !== undefined) {
				total[`${name}Repeats`]++;
				total.repeatBytes += Math.min(before, next) - at;
			}
			at = next;
		}
	}
	return { ...total, repeats: total.chunkRepeats + total.pageRepeats };
}
