import { Sha256 } from './sha256.js';

/**
 * Hash signed, interleaved samples in little-endian whole bytes, the layout used by FLAC's optional MD5.
 * The browser's SHA-256 nominates positions. Only the API's decode proves a match.
 */
export type Audio = { sha256: string; sample_rate: number; bits: number; channels: number; samples: number };
/** One Vorbis comment as the file writes it: its name upper-cased, and its value. */
export type Comment = [name: string, value: string];
/**
 * Keep repeated comments in file order. Unreadable tags give null without invalidating the audio.
 * Audio requires one complete, valid FLAC stream with a declared length.
 */
export type FlacFile = { audio?: Audio; comments: Comment[] | null };

type Info = { minBlock: number; maxBlock: number; rate: number; channels: number; bits: number; total: number };

const MAX_BLOCKS = 1024;
const RATES = [0, 88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000];
const SAMPLE_BITS = [0, 8, 12, -1, 16, 20, 24, 32];
const FIXED = [[], [1], [2, -1], [3, -3, 1], [4, -6, 4, -1]];
const MIN_NUMBER_BITS = [0, 7, 11, 16, 21, 26, 31];
const CRC16 = Uint16Array.from({ length: 256 }, (_, i) => {
	let crc = i << 8;
	for (let bit = 0; bit < 8; bit++) crc = crc & 0x8000 ? (crc << 1) ^ 0x8005 : crc << 1;
	return crc;
});

class Invalid extends Error {}
const invalid = (): never => {
	throw new Invalid();
};

/** Reads a file's comments and, by decoding every frame, its exact audio. The caller bounds the file's size. */
export async function readFlac(file: Blob, pause = () => new Promise<void>((resolve) => setTimeout(resolve))): Promise<FlacFile> {
	const bytes = new Uint8Array(await file.arrayBuffer());
	const head = metadata(bytes);
	if (!head) return { comments: null };
	try {
		return { audio: await decode(bytes, head.audioAt, head.info, pause), comments: head.comments };
	} catch (cause) {
		if (cause instanceof Invalid) return { comments: head.comments };
		throw cause;
	}
}

/**
 * STREAMINFO, where the audio starts, and the comments: null unless every block is a type FLAC defines and holds
 * exactly its own layout, there is one comment block at most, and a frame starts right after the last block.
 */
function metadata(bytes: Uint8Array): { info: Info; comments: Comment[] | null; audioAt: number } | undefined {
	if (bytes.length < 42 || String.fromCharCode(...bytes.subarray(0, 4)) !== 'fLaC') return;
	const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
	let at = 4;
	let info: Info | undefined;
	let whole = true;
	const found: (Comment[] | null)[] = [];
	for (let block = 0; block < MAX_BLOCKS; block++) {
		if (at + 4 > bytes.length) return;
		const type = bytes[at] & 0x7f;
		const length = view.getUint32(at) & 0xffffff;
		const body = at + 4;
		if (body + length > bytes.length || (block === 0) !== (type === 0) || (type === 0 && length !== 34)) return;
		const payload = bytes.subarray(body, body + length);
		if (type === 0) {
			const packed = view.getBigUint64(body + 10);
			info = {
				minBlock: view.getUint16(body), maxBlock: view.getUint16(body + 2),
				rate: Number(packed >> 44n), channels: Number((packed >> 41n) & 7n) + 1,
				bits: Number((packed >> 36n) & 31n) + 1, total: Number(packed & 0xfffffffffn)
			};
		} else if (type === 4) found.push(vorbis(payload));
		else whole &&= blockWhole(type, payload);
		at = body + length;
		if (bytes[body - 4] & 0x80) {
			const frame = bytes[at] === 0xff && (bytes[at + 1] & 0xfe) === 0xf8;
			const comments = whole && frame && found.length <= 1 ? (found.length ? found[0] : []) : null;
			return info && { info, comments, audioAt: at };
		}
	}
}

/** Reads a block front to back and refuses to read past its end. */
class Cursor {
	at = 0;
	constructor(readonly bytes: Uint8Array) {}
	take(n: number): Uint8Array {
		if (this.at + n > this.bytes.length) throw new Invalid();
		this.at += n;
		return this.bytes.subarray(this.at - n, this.at);
	}
	length(littleEndian: boolean): number {
		return new DataView(this.take(4).slice().buffer).getUint32(0, littleEndian);
	}
}

/** A metadata block other than the comments holds exactly its own layout. */
function blockWhole(type: number, body: Uint8Array): boolean {
	const cursor = new Cursor(body);
	try {
		switch (type) {
			case 1: return body.every((b) => b === 0);
			case 2: return body.length >= 4 && body.subarray(0, 4).every((b) => b >= 0x20 && b < 0x7f);
			case 3: return body.length % 18 === 0;
			case 5:
				cursor.take(395);
				for (let tracks = cursor.take(1)[0]; tracks > 0; tracks--) {
					cursor.take(35);
					for (let points = cursor.take(1)[0]; points > 0; points--) cursor.take(12);
				}
				break;
			case 6:
				cursor.take(4);
				cursor.take(cursor.length(false));
				cursor.take(cursor.length(false));
				cursor.take(16);
				cursor.take(cursor.length(false));
				break;
			default: return false;
		}
		return cursor.at === body.length;
	} catch {
		return false;
	}
}

/** One VORBIS_COMMENT block's comments, or null unless the block holds exactly them, each a legal name, `=` and UTF-8. */
function vorbis(block: Uint8Array): Comment[] | null {
	const cursor = new Cursor(block);
	const utf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
	try {
		utf8.decode(cursor.take(cursor.length(true)));
		const comments: Comment[] = [];
		for (let count = cursor.length(true); count > 0; count--) {
			const field = cursor.take(cursor.length(true));
			const split = field.indexOf(0x3d); // `=`: the name before it is printable ASCII
			const name = field.subarray(0, split);
			if (split < 1 || !name.every((b) => b >= 0x20 && b <= 0x7d)) return null;
			comments.push([utf8.decode(name).toUpperCase(), utf8.decode(field.subarray(split + 1))]);
		}
		return cursor.at === block.length ? comments : null;
	} catch {
		return null;
	}
}

/** Every frame in order, held to the rules the API's importer holds them to, hashed as decoded. */
async function decode(bytes: Uint8Array, start: number, info: Info, pause: () => Promise<void>): Promise<Audio> {
	if (!info.total || !info.rate || info.maxBlock < 16 || info.minBlock > info.maxBlock) invalid();
	const reader = new Reader(bytes);
	const channels = Array.from({ length: info.channels }, () => new Float64Array(info.maxBlock));
	const width = Math.ceil(info.bits / 8);
	const pcm = new Uint8Array(info.maxBlock * info.channels * width);
	const hash = new Sha256();
	const fixed = info.minBlock === info.maxBlock;
	let [at, samples, frames, last] = [start, 0, 0, false];
	let paused = performance.now();
	while (at < bytes.length) {
		if (last) invalid();
		const frame = decodeFrame(reader, at, info, channels);
		if (fixed ? frame.variable || frame.number !== frames++ : !frame.variable || frame.number !== samples) invalid();
		last = frame.block < (fixed ? info.maxBlock : info.minBlock);
		samples += frame.block;
		if (samples > info.total) invalid();
		let out = 0;
		for (let i = 0; i < frame.block; i++) {
			for (const channel of channels) {
				const sample = channel[i] | 0;
				for (let b = 0; b < width; b++) pcm[out++] = sample >> (8 * b);
			}
		}
		hash.update(pcm.subarray(0, out));
		at = frame.end;
		if (performance.now() - paused > 30) {
			await pause();
			paused = performance.now();
		}
	}
	if (samples !== info.total) invalid();
	return { sha256: hash.hex(), sample_rate: info.rate, bits: info.bits, channels: info.channels, samples };
}

function decodeFrame(reader: Reader, at: number, info: Info, channels: Float64Array[]) {
	const bytes = reader.bytes;
	if (at + 5 > bytes.length || bytes[at] !== 0xff || (bytes[at + 1] & 0xfe) !== 0xf8 || bytes[at + 3] & 1) invalid();
	const variable = bytes[at + 1] === 0xf9;
	const [blockCode, rateCode] = [bytes[at + 2] >> 4, bytes[at + 2] & 15];
	const assignment = bytes[at + 3] >> 4;
	const sizeCode = (bytes[at + 3] >> 1) & 7;
	if (assignment > 10 || (assignment <= 7 ? assignment + 1 : 2) !== info.channels) invalid();
	if ((sizeCode ? SAMPLE_BITS[sizeCode] : info.bits) !== info.bits) invalid();
	const ones = Math.clz32(~(bytes[at + 4] << 24));
	const width = ones === 0 ? 1 : ones >= 2 && ones <= 6 ? ones : ones === 7 && variable ? 7 : invalid();
	let number = bytes[at + 4] & (0x7f >> (width === 1 ? 0 : width));
	for (let i = 1; i < width; i++) {
		const next = bytes[at + 4 + i];
		if ((next & 0xc0) !== 0x80) invalid();
		number = number * 64 + (next & 0x3f);
	}
	if (width > 1 && number < 2 ** MIN_NUMBER_BITS[width - 1]) invalid();
	let end = at + 4 + width;
	const read = (n: number) => {
		if (end + n > bytes.length) invalid();
		let value = 0;
		for (let i = 0; i < n; i++) value = value * 256 + bytes[end++];
		return value;
	};
	const block = blockCode === 0 ? invalid() : blockCode === 1 ? 192 : blockCode <= 5 ? 576 << (blockCode - 2)
		: blockCode === 6 ? read(1) + 1 : blockCode === 7 ? read(2) + 1 : 256 << (blockCode - 8);
	const rate = rateCode === 0 ? info.rate : rateCode <= 11 ? RATES[rateCode] : rateCode === 12 ? read(1) * 1000
		: rateCode === 13 ? read(2) : rateCode === 14 ? read(2) * 10 : invalid();
	if (block > info.maxBlock || block > 65535 || rate !== info.rate || end >= bytes.length) invalid();
	let crc8 = 0;
	for (let i = at; i < end; i++) {
		crc8 ^= bytes[i];
		for (let bit = 0; bit < 8; bit++) crc8 = ((crc8 << 1) ^ (crc8 & 0x80 ? 7 : 0)) & 0xff;
	}
	if (crc8 !== bytes[end++]) invalid();
	reader.pos = end * 8;
	for (const [c, channel] of channels.entries()) {
		const side = (assignment === 9 && c === 0) || ((assignment === 8 || assignment === 10) && c === 1);
		subframe(reader, channel, block, info.bits + (side ? 1 : 0));
	}
	if (assignment >= 8) restoreStereo(assignment, channels[0], channels[1], block, info.bits);
	if (reader.pos & 7 && reader.bits(8 - (reader.pos & 7))) invalid();
	const footer = reader.pos >>> 3;
	if (footer + 2 > bytes.length) invalid();
	let crc16 = 0;
	for (let i = at; i < footer; i++) crc16 = ((crc16 << 8) & 0xffff) ^ CRC16[(crc16 >> 8) ^ bytes[i]];
	if (crc16 !== ((bytes[footer] << 8) | bytes[footer + 1])) invalid();
	return { number, variable, block, end: footer + 2 };
}

function subframe(reader: Reader, out: Float64Array, block: number, channelBits: number) {
	if (reader.bits(1)) invalid();
	const type = reader.bits(6);
	let wasted = 0;
	if (reader.bits(1)) {
		wasted = 1;
		while (!reader.bits(1)) if (++wasted >= channelBits) invalid();
	}
	const bits = channelBits - wasted;
	if (type === 0) out.fill(reader.signed(bits), 0, block);
	else if (type === 1) for (let i = 0; i < block; i++) out[i] = reader.signed(bits);
	else if (type >= 8 && type <= 12) {
		const coefficients = FIXED[type - 8];
		for (let i = 0; i < coefficients.length; i++) out[i] = reader.signed(bits);
		predict(reader, out, block, bits, coefficients, 0);
	} else if (type >= 32) {
		const order = type - 31;
		for (let i = 0; i < order; i++) out[i] = reader.signed(bits);
		const precision = reader.bits(4) + 1;
		const shift = reader.bits(5);
		if (precision === 16 || shift > 15) invalid();
		const coefficients = Array.from({ length: order }, () => reader.signed(precision));
		predict(reader, out, block, bits, coefficients, shift);
	} else invalid();
	if (wasted) for (let i = 0; i < block; i++) out[i] *= 2 ** wasted;
}

/** Adds each prediction to the residual after the warm-up samples. Every sum is below 2^53, so it is exact. */
function predict(reader: Reader, out: Float64Array, block: number, bits: number, coefficients: number[], shift: number) {
	const order = coefficients.length;
	residual(reader, out, block, order);
	const [half, scale] = [2 ** (bits - 1), 2 ** shift];
	for (let i = order; i < block; i++) {
		let prediction = 0;
		for (let j = 0; j < order; j++) prediction += coefficients[j] * out[i - 1 - j];
		const sample = Math.floor(prediction / scale) + out[i];
		if (sample < -half || sample >= half) invalid();
		out[i] = sample;
	}
}

function residual(reader: Reader, out: Float64Array, block: number, order: number) {
	const method = reader.bits(2);
	if (method > 1) invalid();
	const [parameterBits, escape] = method ? [5, 31] : [4, 15];
	const partitionOrder = reader.bits(4);
	const size = block >> partitionOrder;
	if (size << partitionOrder !== block || size <= order) invalid();
	let i = order;
	for (let partition = 0; partition < 1 << partitionOrder; partition++) {
		const end = i + (partition ? size : size - order);
		const parameter = reader.bits(parameterBits);
		if (parameter === escape) {
			const width = reader.bits(5);
			while (i < end) out[i++] = width ? reader.signed(width) : 0;
		} else while (i < end) out[i++] = reader.rice(parameter);
	}
}

function restoreStereo(assignment: number, first: Float64Array, second: Float64Array, block: number, bits: number) {
	const half = 2 ** (bits - 1);
	for (let i = 0; i < block; i++) {
		const [a, b] = [first[i], second[i]];
		const right = assignment === 8 ? a - b : assignment === 9 ? b : a - Math.floor(b / 2);
		const left = assignment === 8 ? a : assignment === 9 ? a + b : right + b;
		if (left < -half || left >= half || right < -half || right >= half) invalid();
		first[i] = left;
		second[i] = right;
	}
}

class Reader {
	pos = 0;
	readonly bytes: Uint8Array;

	constructor(bytes: Uint8Array) {
		this.bytes = bytes;
	}

	/** The next `n` (up to 32) bits, unsigned. */
	bits(n: number): number {
		let value = 0;
		while (n > 0) {
			const byte = this.bytes[this.pos >>> 3];
			if (byte === undefined) invalid();
			const left = 8 - (this.pos & 7);
			const take = left < n ? left : n;
			value = value * (1 << take) + ((byte >>> (left - take)) & ((1 << take) - 1));
			this.pos += take;
			n -= take;
		}
		return value;
	}

	signed(n: number): number {
		const value = this.bits(n);
		return value >= 2 ** (n - 1) ? value - 2 ** n : value;
	}

	rice(parameter: number): number {
		let quotient = 0;
		for (;;) {
			const byte = this.bytes[this.pos >>> 3];
			if (byte === undefined) invalid();
			const used = this.pos & 7;
			const rest = (byte << used) & 0xff;
			if (rest) {
				const zeros = Math.clz32(rest) - 24;
				quotient += zeros;
				this.pos += zeros + 1;
				break;
			}
			quotient += 8 - used;
			this.pos += 8 - used;
		}
		const folded = quotient * 2 ** parameter + this.bits(parameter);
		return folded % 2 ? -(folded + 1) / 2 : folded / 2;
	}
}
