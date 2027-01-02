import { createCipheriv, createECDH, hkdfSync, randomBytes } from 'node:crypto';
import { header } from './fixtures.mjs';

export const PIECE_MS = 10_000;
const SUBCHUNK = 16 * 1024;
const BURST_MS = 60_000;
const AUDIO_MS_PER_WALL_MS = 2; // Mirrors workers/stream/src/clock.rs.
const STORED_CHUNK = 64 * 1024;
const PAGE_CHUNKS = 256;
const PAGE_HEADER = 92;

const be = (value, bytes) => {
	const out = Buffer.alloc(bytes);
	out.writeBigUInt64BE(BigInt(value), bytes - 8);
	return out;
};
const u32 = (value) => be(value, 8).subarray(4);
const lp = (bytes) => Buffer.concat([u32(bytes.length), bytes]);

export class Server {
	constructor(track, play, protocol = 2) {
		this.track = track;
		this.play = Buffer.from(play);
		this.protocol = protocol;
		this.epoch = 7;
		this.pieceBytes = Math.floor((track.file.length * PIECE_MS) / track.durationMs);
		this.bucket = { ms: BURST_MS, at: 0 };
	}

	agree(clientPub) {
		const pair = createECDH('prime256v1');
		const pub = pair.generateKeys();
		const client = Buffer.from(clientPub, 'hex');
		const info = Buffer.concat([Buffer.from(`nntune-piece-v${this.protocol}`), lp(be(this.epoch, 8)), lp(Buffer.from('track')), lp(client), lp(pub)]);
		this.transport = Buffer.from(hkdfSync('sha256', pair.computeSecret(client), this.play, info, 32));
		return pub.toString('hex');
	}

	admit(now, costMs) {
		const { bucket } = this;
		bucket.ms = Math.min(BURST_MS, bucket.ms + AUDIO_MS_PER_WALL_MS * Math.max(0, Math.floor(now) - bucket.at));
		bucket.at = Math.max(bucket.at, Math.floor(now));
		if (costMs > bucket.ms) {
			const shortfall = Math.min(costMs, BURST_MS) - bucket.ms;
			return Math.max(1, Math.ceil(shortfall / (AUDIO_MS_PER_WALL_MS * 1000)));
		}
		bucket.ms -= costMs;
		return 0;
	}

	costMs(bytes) {
		return Math.ceil((bytes * this.track.durationMs) / this.track.file.length);
	}

	cancelledCostMs(read, n) {
		if (!read && n >= 500_000) return 2_000;
		if (read && 'atMs' in read) return read.leadMs;
		return read ? this.costMs(read.length) : PIECE_MS;
	}

	seal(n, start, end) {
		const plain = this.track.file.subarray(start, end);
		const salt = randomBytes(16);
		const expires = Math.floor(Date.now() / 1000) + 30;
		const head = Buffer.concat([Buffer.of(this.protocol), u32(this.play.length).subarray(2), this.play, be(this.epoch, 8), u32(n), salt, be(expires, 8)]);
		const info = Buffer.concat([Buffer.from(`nntune-piece-v${this.protocol}`), lp(this.play), lp(be(this.epoch, 8)), lp(u32(n))]);
		const key = Buffer.from(hkdfSync('sha256', this.transport, salt, info, 32));
		const count = Math.max(1, Math.ceil(plain.length / SUBCHUNK));
		const parts = [head];
		for (let i = 0; i < count; i++) {
			const cipher = createCipheriv('aes-256-gcm', key, Buffer.concat([Buffer.alloc(8), u32(i)]));
			cipher.setAAD(Buffer.concat([head, u32(i), Buffer.of(i + 1 === count ? 1 : 0)]));
			parts.push(cipher.update(plain.subarray(i * SUBCHUNK, (i + 1) * SUBCHUNK)), cipher.final(), cipher.getAuthTag());
		}
		return Buffer.concat(parts);
	}

	storedBytes(start, end) {
		const size = this.track.file.length;
		const chunks = Math.ceil(size / STORED_CHUNK);
		const [first, last] = [Math.floor(start / STORED_CHUNK), Math.floor((end - 1) / STORED_CHUNK)];
		let bytes = Math.min(size, (last + 1) * STORED_CHUNK) - first * STORED_CHUNK + (last - first + 1) * 16 + (first === 0 ? 48 : 0);
		for (let page = Math.floor(first / PAGE_CHUNKS); page <= Math.floor(last / PAGE_CHUNKS); page++) {
			bytes += PAGE_HEADER + 32 * Math.min(PAGE_CHUNKS, chunks - page * PAGE_CHUNKS);
		}
		return bytes;
	}

	piece(n, now) {
		const label = n;
		const short = n >= 500_000;
		if (short) n -= 500_000;
		const ms = short ? 2_000 : PIECE_MS;
		const bytes = Math.floor((this.track.file.length * ms) / this.track.durationMs);
		const start = n * bytes, count = Math.ceil(this.track.durationMs / ms);
		if (n >= count) return { kind: 'not_found' };
		const end = n + 1 === count ? this.track.file.length : start + bytes;
		const wait = this.admit(now, this.costMs(end - start));
		if (wait) return { kind: 'budget', retryAfterSeconds: wait };
		return { kind: 'piece', sealed: this.seal(label, start, end), stored: this.storedBytes(start, end), reads: 1, start, end };
	}

	sliceAt(label, ms, leadMs, now) {
		const { file, durationMs } = this.track;
		const final = Math.ceil(file.length / STORED_CHUNK) - 1;
		let [lo, hi] = [{ ms: 0, at: 0 }, { ms: durationMs, at: file.length }];
		let run = null;
		let [stored, reads, jumps] = [0, 0, 0];
		const extend = (first, last, by) => {
			stored += this.storedBytes(by * STORED_CHUNK, Math.min(file.length, (by + 1) * STORED_CHUNK));
			reads++;
			run = { first, last };
		};
		const guess = () => {
			const share = jumps < 3 ? (ms - lo.ms) / Math.max(1, hi.ms - lo.ms) : 0.5;
			return Math.min(final, Math.floor((lo.at + share * (hi.at - lo.at)) / STORED_CHUNK));
		};
		for (;;) {
			if (!run) {
				const chunk = guess();
				jumps++;
				extend(chunk, chunk, chunk);
			}
			const frames = this.frames(run);
			const [head, tail] = [frames[0], frames.at(-1)];
			const forward = () => extend(run.first, run.last + 1, run.last + 1);
			if (!head) {
				if (run.last < final) forward();
				else extend(run.first - 1, run.last, run.first - 1);
			} else if (head.ms > ms && run.first > 0) {
				hi = head;
				if (guess() >= run.first - 1) extend(run.first - 1, run.last, run.first - 1);
				else run = null;
			} else if (tail.ms >= ms + leadMs || run.last === final) {
				const from = frames.findLast((frame) => frame.ms <= ms) ?? head;
				const next = frames.find((frame) => frame.ms >= ms + leadMs);
				return this.answer(label, from.at, next?.at ?? file.length, now, { stored, reads, next: next && { from: next.at, ms: next.ms } });
			} else {
				if (tail.ms <= ms) lo = tail;
				if (tail.ms > ms || guess() <= run.last + 1) forward();
				else run = null;
			}
			if (reads > 40) throw new Error('the search did not settle');
		}
	}

	/** Frame starts in a run of chunks. A frame counts only if its neighbour is there too, because compressed audio can match a header by chance. */
	frames({ first, last }) {
		const { file } = this.track;
		const end = Math.min(file.length, (last + 1) * STORED_CHUNK);
		const found = [];
		for (let at = first * STORED_CHUNK; at < end - 16; at++) {
			if (file[at] !== 0xff) continue;
			const frame = header(file, at);
			if (frame) found.push({ at, ...frame });
		}
		const numbers = new Set(found.map((frame) => frame.number));
		const real = found.filter(({ number }) => numbers.has(number + 1) || numbers.has(number - 1));
		const block = real.find((frame) => frame.block)?.block;
		return real.map(({ at, number, rate }) => ({ at, ms: (number * block * 1000) / rate }));
	}

	sliceFrom(label, from, length, now) {
		const end = Math.min(this.track.file.length, from + Math.min(length, this.pieceBytes));
		return this.answer(label, from, end, now, { stored: this.storedBytes(from, end), reads: 1, next: end < this.track.file.length ? { from: end } : undefined });
	}

	answer(label, start, end, now, rest) {
		const wait = this.admit(now, this.costMs(end - start));
		if (wait) return { kind: 'budget', retryAfterSeconds: wait };
		return { kind: 'piece', sealed: this.seal(label, start, end), start, end, ...rest };
	}
}
