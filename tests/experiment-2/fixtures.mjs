import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

export function random(seed) {
	let a = seed >>> 0;
	return () => {
		a = (a + 0x6d2b79f5) >>> 0;
		let t = Math.imul(a ^ (a >>> 15), 1 | a);
		t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
		return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
	};
}

const STEADY = [[1, -14]];
const SONG = [[0.08, -46], [0.17, -30], [0.2, -12], [0.12, -26], [0.2, -10], [0.08, -44], [0.12, -9], [0.03, -60]];

export const TRACKS = [
	{ name: 'cd-steady', rate: 44100, bits: 16, seconds: 240, seed: 42, shape: STEADY },
	{ name: 'cd-song', rate: 44100, bits: 16, seconds: 240, seed: 43, shape: SONG },
	{ name: 'hires-song', rate: 96000, bits: 24, seconds: 120, seed: 44, shape: SONG }
];

function pcm({ rate, bits, seconds, seed, shape }) {
	const next = random(seed);
	const total = rate * seconds;
	const width = bits / 8;
	const full = 2 ** (bits - 1) - 1;
	const data = Buffer.alloc(total * 2 * width);
	const sections = [];
	let from = 0;
	for (const [share, db] of shape) {
		sections.push({ from, gain: 10 ** (db / 20) });
		from += share * total;
	}
	let section = 0;
	let low = [0, 0];
	for (let i = 0; i < total; i++) {
		if (section + 1 < sections.length && i >= sections[section + 1].from) section++;
		const { gain } = sections[section];
		for (let ch = 0; ch < 2; ch++) {
			low[ch] = 0.9 * low[ch] + 0.35 * (next() * 2 - 1);
			const tone = 0.4 * Math.sin((2 * Math.PI * (ch ? 660 : 440) * i) / rate);
			const value = Math.max(-1, Math.min(1, gain * (low[ch] + tone)));
			data.writeIntLE(Math.round(value * full), (i * 2 + ch) * width, width);
		}
	}
	return data;
}

const CRC8 = Uint8Array.from({ length: 256 }, (_, b) => {
	for (let i = 0; i < 8; i++) b = b & 0x80 ? ((b << 1) ^ 0x07) & 0xff : (b << 1) & 0xff;
	return b;
});

const RATES = [0, 88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000];

export function header(file, at) {
	if (at + 16 > file.length || file[at] !== 0xff || (file[at + 1] & 0xfe) !== 0xf8) return null;
	const lead = file[at + 4];
	const extra = lead < 0x80 ? 0 : lead < 0xe0 ? 1 : lead < 0xf0 ? 2 : lead < 0xf8 ? 3 : 4;
	let number = extra ? lead & (0x3f >> extra) : lead;
	for (let i = 1; i <= extra; i++) number = number * 64 + (file[at + 4 + i] & 0x3f);
	const sizeCode = file[at + 2] >> 4;
	const end = at + 5 + extra + (sizeCode === 6 ? 1 : sizeCode === 7 ? 2 : 0) + [0, 1, 2, 2][Math.max(0, (file[at + 2] & 15) - 11)];
	let crc = 0;
	for (let i = at; i < end; i++) crc = CRC8[crc ^ file[i]];
	if (crc !== file[end]) return null;
	const block = sizeCode === 1 ? 192 : sizeCode < 6 ? 144 << sizeCode : sizeCode < 8 ? 0 : 1 << sizeCode;
	return { number, block, rate: RATES[file[at + 2] & 15] ?? 0 };
}

export function frameOffsets(file) {
	let at = 4;
	for (let last = false; !last; ) {
		last = (file[at] & 0x80) !== 0;
		at += 4 + file.readUIntBE(at + 1, 3);
	}
	const offsets = [];
	for (; at < file.length; at++) {
		if (file[at] === 0xff && header(file, at)?.number === offsets.length) offsets.push(at);
	}
	return offsets;
}

export function loadTrack(track, dir) {
	mkdirSync(dir, { recursive: true });
	const path = join(dir, `${track.name}.flac`);
	const raw = `${path}.${process.pid}.raw`;
	const made = `${path}.${process.pid}`;
	if (!existsSync(path)) {
		writeFileSync(raw, pcm(track));
		execFileSync('flac', ['--silent', '--force', '-5', '--no-padding', '--force-raw-format', '--endian=little', '--sign=signed',
			'--channels=2', `--bps=${track.bits}`, `--sample-rate=${track.rate}`, '-o', made, raw]);
		rmSync(raw);
		renameSync(made, path);
	}
	const file = readFileSync(path);
	const block = file.readUInt16BE(8);
	const offsets = frameOffsets(file);
	const samples = track.rate * track.seconds;
	if (offsets.length !== Math.ceil(samples / block)) throw new Error(`${track.name}: ${offsets.length} frames found`);
	const width = track.bits / 8;
	const decoded = execFileSync('flac', ['--silent', '--decode', '--stdout', '--force-raw-format', '--endian=little', '--sign=signed', path],
		{ maxBuffer: 2 ** 31 - 1 });
	const scale = 2 ** (track.bits - 1);
	return {
		...track, file, block, offsets, samples,
		durationMs: track.seconds * 1000,
		sha256: createHash('sha256').update(file).digest('hex'),
		sample: (i, ch) => decoded.readIntLE((i * 2 + ch) * width, width) / scale
	};
}
