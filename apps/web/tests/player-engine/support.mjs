// Runs in the browser. A second, independent implementation of the piece
// protocol (WebCrypto) and a FLAC writer, so the engine is checked against
// bytes it did not make. The label and version come from the engine's manifest.

const enc = new TextEncoder();
const SUBCHUNK = 16 * 1024;

function crc8(bytes) {
	let crc = 0;
	for (const b of bytes) {
		crc ^= b;
		for (let i = 0; i < 8; i++) crc = crc & 0x80 ? ((crc << 1) ^ 0x07) & 0xff : (crc << 1) & 0xff;
	}
	return crc;
}

function crc16(bytes) {
	let crc = 0;
	for (const b of bytes) {
		crc ^= b << 8;
		for (let i = 0; i < 8; i++) crc = crc & 0x8000 ? ((crc << 1) ^ 0x8005) & 0xffff : (crc << 1) & 0xffff;
	}
	return crc;
}

function utf8Number(n) {
	if (n < 0x80) return [n];
	const extra = n < 0x800 ? 1 : n < 0x10000 ? 2 : n < 0x200000 ? 3 : n < 0x4000000 ? 4 : 5;
	const out = [((0xff << (7 - extra)) & 0xff) | (n / 2 ** (6 * extra))];
	for (let i = extra - 1; i >= 0; i--) out.push(0x80 | (Math.floor(n / 2 ** (6 * i)) & 0x3f));
	return out;
}

/** A FLAC of one sine per channel (stereo unless `channels` says otherwise), written with verbatim subframes. `rate`, `bits` 16 or 24. */
export function flac({ rate = 44100, bits = 16, seconds, hzLeft = 440, hzRight = 880, block = 4096, channels = 2 }) {
	const total = Math.floor(rate * seconds);
	const width = bits / 8;
	const amp = (2 ** (bits - 1) - 1) * 0.5;
	const out = [];
	const push = (...bytes) => out.push(...bytes);
	push(0x66, 0x4c, 0x61, 0x43, 0x80, 0, 0, 34);
	push(block >> 8, block & 0xff, block >> 8, block & 0xff, 0, 0, 0, 0, 0, 0);
	const packed = (BigInt(rate) << 44n) | (BigInt(channels - 1) << 41n) | (BigInt(bits - 1) << 36n) | BigInt(total);
	for (let i = 7; i >= 0; i--) push(Number((packed >> BigInt(i * 8)) & 0xffn));
	for (let i = 0; i < 16; i++) push(0);
	let frameNo = 0;
	const frames = [];
	for (let at = 0; at < total; at += block, frameNo++) {
		const size = Math.min(block, total - at);
		const head = [0xff, 0xf8, 0x70, ((channels - 1) << 4) | ((bits === 16 ? 0b100 : 0b110) << 1), ...utf8Number(frameNo), (size - 1) >> 8, (size - 1) & 0xff];
		head.push(crc8(head));
		const frame = [...head];
		for (const hz of [hzLeft, hzRight, 660, 550].slice(0, channels)) {
			frame.push(0b00000010);
			for (let i = 0; i < size; i++) {
				const v = Math.round(Math.sin(((at + i) * hz * 2 * Math.PI) / rate) * amp);
				for (let b = width - 1; b >= 0; b--) frame.push((v >> (8 * b)) & 0xff);
			}
		}
		const crc = crc16(frame);
		frame.push(crc >> 8, crc & 0xff);
		frames.push(frame);
	}
	let size = out.length;
	for (const f of frames) size += f.length;
	const file = new Uint8Array(size);
	file.set(out, 0);
	let pos = out.length;
	for (const f of frames) {
		file.set(f, pos);
		pos += f.length;
	}
	return file;
}

const hex = (bytes) => Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
const unhex = (text) => Uint8Array.from(text.match(/../g), (p) => parseInt(p, 16));

function concat(...parts) {
	const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
	let at = 0;
	for (const p of parts) {
		out.set(p, at);
		at += p.length;
	}
	return out;
}

const be = (value, bytes) => {
	const out = new Uint8Array(bytes);
	let v = BigInt(value);
	for (let i = bytes - 1; i >= 0; i--, v >>= 8n) out[i] = Number(v & 0xffn);
	return out;
};
const lp = (bytes) => concat(be(bytes.length, 4), bytes);

/** What the stream Worker does: agree a key with the engine's public key, then seal pieces. */
export class Sealer {
	constructor(transport, serverPub, label, version, play, epoch) {
		Object.assign(this, { transport, serverPub, label, version, play, epoch });
	}

	static async create({ clientPub, play, track, epoch = 7, label, version }) {
		const pair = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, true, ['deriveBits']);
		const serverPub = new Uint8Array(await crypto.subtle.exportKey('raw', pair.publicKey));
		const clientKey = await crypto.subtle.importKey('raw', unhex(clientPub), { name: 'ECDH', namedCurve: 'P-256' }, false, []);
		const shared = await crypto.subtle.deriveBits({ name: 'ECDH', public: clientKey }, pair.privateKey, 256);
		const ikm = await crypto.subtle.importKey('raw', shared, 'HKDF', false, ['deriveBits']);
		const info = concat(enc.encode(label), lp(be(epoch, 8)), lp(enc.encode(track)), lp(unhex(clientPub)), lp(serverPub));
		const transport = new Uint8Array(await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: enc.encode(play), info }, ikm, 256));
		return new Sealer(transport, serverPub, enc.encode(label), version, enc.encode(play), epoch);
	}

	get serverPubHex() {
		return hex(this.serverPub);
	}

	async seal(n, plain, expiresAt = Math.floor(Date.now() / 1000) + 30) {
		const salt = crypto.getRandomValues(new Uint8Array(16));
		const header = concat(Uint8Array.of(this.version), be(this.play.length, 2), this.play, be(this.epoch, 8), be(n, 4), salt, be(expiresAt, 8));
		const ikm = await crypto.subtle.importKey('raw', this.transport, 'HKDF', false, ['deriveBits']);
		const info = concat(this.label, lp(this.play), lp(be(this.epoch, 8)), lp(be(n, 4)));
		const keyBytes = await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt, info }, ikm, 256);
		const key = await crypto.subtle.importKey('raw', keyBytes, 'AES-GCM', false, ['encrypt']);
		const count = Math.max(1, Math.ceil(plain.length / SUBCHUNK));
		const parts = [header];
		for (let i = 0; i < count; i++) {
			const msg = plain.subarray(i * SUBCHUNK, Math.min(plain.length, (i + 1) * SUBCHUNK));
			const aad = concat(header, be(i, 4), Uint8Array.of(i + 1 === count ? 1 : 0));
			const iv = concat(new Uint8Array(8), be(i, 4));
			parts.push(new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: aad }, key, msg)));
		}
		return concat(...parts).buffer;
	}
}

/**
 * A `fetchPiece` like the real route's. Pieces are cut by byte offset at the average
 * bitrate, so a frame straddles each cut. `script(n, attempt)` can answer something other
 * than the piece, such as `{ kind: 'budget', retryAfterSeconds: 1 }`.
 */
export function pieceSource({ sealer, file, durationMs, script = () => null, delayMs = 0 }) {
	const pieceBytes = Math.floor((file.length * 10_000) / durationMs);
	const count = Math.ceil(file.length / pieceBytes);
	const log = [];
	const attempts = new Map();
	const fetchPiece = async (n, signal) => {
		const attempt = (attempts.get(n) ?? 0) + 1;
		attempts.set(n, attempt);
		log.push({ n, attempt, at: performance.now() });
		const delay = typeof delayMs === 'function' ? delayMs(n, attempt) : delayMs;
		if (delay) {
			await new Promise((resolve, reject) => {
				const timer = setTimeout(resolve, delay);
				signal.addEventListener('abort', () => (clearTimeout(timer), reject(signal.reason)), { once: true });
			});
		}
		if (signal.aborted) throw signal.reason;
		const scripted = script(n, attempt);
		if (scripted) return scripted;
		if (n >= count) return { kind: 'not_found' };
		const bytes = await sealer.seal(n, file.subarray(n * pieceBytes, Math.min(file.length, (n + 1) * pieceBytes)));
		return { kind: 'piece', bytes };
	};
	return { fetchPiece, log, count };
}

/** Records what the engine renders, per channel, through the page's own graph. */
export function capture(context, node) {
	const processor = context.createScriptProcessor(4096, 2, 2);
	const left = [];
	const right = [];
	processor.onaudioprocess = (e) => {
		left.push(e.inputBuffer.getChannelData(0).slice());
		right.push(e.inputBuffer.getChannelData(1).slice());
	};
	node.connect(processor);
	processor.connect(context.destination);
	const flat = (chunks, from) => {
		const parts = chunks.slice(from);
		const out = new Float32Array(parts.reduce((n, p) => n + p.length, 0));
		let at = 0;
		for (const p of parts) {
			out.set(p, at);
			at += p.length;
		}
		return out;
	};
	return {
		mark: () => left.length,
		left: (from = 0) => flat(left, from),
		right: (from = 0) => flat(right, from),
		stop: () => {
			processor.onaudioprocess = null;
			processor.disconnect();
		}
	};
}

export const rms = (samples) => Math.sqrt(samples.reduce((s, v) => s + v * v, 0) / Math.max(1, samples.length));

/** Frequency from upward zero crossings; the stretch must be steady audio. */
export function frequency(samples, rate) {
	let crossings = 0;
	let first = -1;
	let last = -1;
	for (let i = 1; i < samples.length; i++) {
		if (samples[i - 1] < 0 && samples[i] >= 0) {
			crossings++;
			if (first < 0) first = i;
			last = i;
		}
	}
	return crossings > 1 ? ((crossings - 1) * rate) / (last - first) : 0;
}

/** The longest run of exact zeros, as a gap in the audio. */
export function longestSilence(samples) {
	let best = 0;
	let run = 0;
	for (const v of samples) {
		run = v === 0 ? run + 1 : 0;
		if (run > best) best = run;
	}
	return best;
}

export const wait = (ms) => new Promise((r) => setTimeout(r, ms));

export async function until(check, ms = 8000, step = 20) {
	const stop = performance.now() + ms;
	while (performance.now() < stop) {
		if (check()) return true;
		await wait(step);
	}
	return false;
}

/**
 * A loaded engine playing a fixture track, with the rendered audio captured. `engine` plays on one
 * that is already loaded; `beforeOpen` runs between `begin` and `open`, as the start request does.
 */
export async function session(engineModule, { seconds = 25, rate = 44100, bits = 16, channels = 2, script, delayMs = 0, protocol, engine: loaded, playId, beforeOpen } = {}) {
	const manifest = await (await fetch('/player-engine/manifest.json')).json();
	const engine = loaded ?? (await engineModule.loadEngine());
	const { clientPub } = await engine.begin();
	const play = playId ?? `play-${Math.random().toString(36).slice(2)}`;
	const track = 'track-1';
	const sealer = await Sealer.create({ clientPub, play, track, label: `nntune-piece-v${manifest.protocol}`, version: manifest.protocol });
	const file = flac({ seconds, rate, bits, channels });
	const durationMs = Math.round(seconds * 1000);
	const source = pieceSource({ sealer, file, durationMs, script, delayMs });
	const cap = capture(engine.context, engine.output);
	await beforeOpen?.();
	const started = performance.now();
	const playback = await engine.open({ trackId: track, playId: play, serverPub: sealer.serverPubHex, durationMs, fetchPiece: source.fetchPiece, protocol: protocol ?? manifest.protocol });
	const events = [];
	for (const type of ['state', 'ended', 'error', 'time']) {
		playback.addEventListener(type, (e) => events.push({ type, detail: e.detail, at: performance.now() }));
	}
	return { engine, playback, play, source, cap, events, durationMs, openMs: performance.now() - started, sampleRate: engine.context.sampleRate };
}

/**
 * Plays a one-piece fixture track through an OfflineAudioContext, which needs no audio device,
 * so the same decode runs in a browser on a machine without sound. Firefox has no
 * OfflineAudioContext suspend or resume, so rendering is not chunked: the piece is handed over
 * before rendering starts and the engine plays it to the end by itself.
 */
export async function offlineOnce(engineModule, { seconds = 8, rate = 44100, bits = 16 } = {}) {
	const manifest = await (await fetch('/player-engine/manifest.json')).json();
	const offline = new OfflineAudioContext(2, Math.ceil((seconds + 1) * 44100), 44100);
	Object.defineProperty(offline, 'state', { get: () => 'running' });
	offline.resume = async () => {};
	const engine = await engineModule.loadEngine({ context: offline });
	const { clientPub } = await engine.begin();
	const play = 'play-offline';
	const sealer = await Sealer.create({ clientPub, play, track: 'track-1', label: `nntune-piece-v${manifest.protocol}`, version: manifest.protocol });
	const file = flac({ seconds, rate, bits });
	const durationMs = Math.round(seconds * 1000);
	const source = pieceSource({ sealer, file, durationMs });
	engine.output.connect(offline.destination);
	const playback = await engine.open({ trackId: 'track-1', playId: play, serverPub: sealer.serverPubHex, durationMs, fetchPiece: source.fetchPiece, protocol: manifest.protocol });
	const events = [];
	for (const type of ['state', 'ended', 'error']) playback.addEventListener(type, (e) => events.push({ type, detail: e.detail, at: offline.currentTime }));
	const playing = playback.play().catch(() => {});
	await wait(100);
	const buffer = await offline.startRendering();
	await Promise.race([playing, wait(500)]);
	return { left: buffer.getChannelData(0), right: buffer.getChannelData(1), events, source, playback, engine, rate: 44100 };
}
