const BLOCK = 4096;

const table = (width, poly) => Array.from({ length: 256 }, (_, byte) => {
	const top = 1 << (width - 1), mask = 2 ** width - 1;
	let crc = byte << (width - 8);
	for (let i = 0; i < 8; i++) crc = crc & top ? ((crc << 1) ^ poly) & mask : (crc << 1) & mask;
	return crc;
});
const CRC8 = table(8, 0x07), CRC16 = table(16, 0x8005);
const crc8 = bytes => bytes.reduce((crc, byte) => CRC8[crc ^ byte], 0);
function crc16(bytes) {
	let crc = 0;
	for (const byte of bytes) crc = ((crc << 8) & 0xffff) ^ CRC16[(crc >> 8) ^ byte];
	return crc;
}

function frameNumber(n) {
	if (n < 0x80) return [n];
	const extra = n < 0x800 ? 1 : n < 0x10000 ? 2 : 3;
	const out = [((0xff << (7 - extra)) & 0xff) | (n >> (6 * extra))];
	for (let i = extra - 1; i >= 0; i--) out.push(0x80 | ((n >> (6 * i)) & 0x3f));
	return out;
}

function random(seed) {
	let state = seed >>> 0;
	return () => {
		state = (state + 0x6d2b79f5) >>> 0;
		let t = Math.imul(state ^ (state >>> 15), 1 | state);
		t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
		return (t ^ (t >>> 14)) >>> 0;
	};
}

export function makeFlac({ seconds, rate = 44_100, bits = 16, noiseShare = 1, seed = 1 }) {
	const total = Math.floor(rate * seconds), width = bits / 8, next = random(seed);
	const samples = new Int32Array(total * 2);
	const file = Buffer.alloc(42 + Math.ceil(total / BLOCK) * 32 + total * 2 * width);
	file.write('fLaC');
	file.set([0x80, 0, 0, 34, BLOCK >> 8, BLOCK & 0xff, BLOCK >> 8, BLOCK & 0xff], 4);
	file.writeBigUInt64BE((BigInt(rate) << 44n) | (1n << 41n) | (BigInt(bits - 1) << 36n) | BigInt(total), 18);
	let at = 42, share = noiseShare;
	for (let start = 0, n = 0; start < total; start += BLOCK, n++) {
		const size = Math.min(BLOCK, total - start), from = at;
		if (n % 50 === 0 && noiseShare < 1) share = Math.min(1, noiseShare * (0.4 + (next() % 1200) / 1000));
		const noisy = n === 0 || (next() % 10_000) / 10_000 < share;
		const head = [0xff, 0xf8, 0x70, 0x10 | ((bits === 16 ? 0b100 : 0b110) << 1), ...frameNumber(n), (size - 1) >> 8, (size - 1) & 0xff];
		file.set([...head, crc8(head)], at);
		at += head.length + 1;
		for (let channel = 0; channel < 2; channel++) {
			file[at++] = noisy ? 0b00000010 : 0;
			for (let i = 0; i < (noisy ? size : 1); i++, at += width) {
				const value = noisy ? (next() | 0) >> (33 - bits) : 0;
				if (noisy) samples[2 * (start + i) + channel] = value;
				file.writeIntBE(value, at, width);
			}
		}
		at = file.writeUInt16BE(crc16(file.subarray(from, at)), at);
	}
	return { file: file.subarray(0, at), samples, rate, bits, durationMs: Math.round(seconds * 1000) };
}
