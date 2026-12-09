export type QrMatrix = boolean[][];

// Error correction level M, versions 1-10: [ecc codewords per block, [block count, data codewords per block][]].
const BLOCKS = [
	[10, [[1, 16]]],
	[16, [[1, 28]]],
	[26, [[1, 44]]],
	[18, [[2, 32]]],
	[24, [[2, 43]]],
	[16, [[4, 27]]],
	[18, [[4, 31]]],
	[22, [[2, 38], [2, 39]]],
	[22, [[3, 36], [2, 37]]],
	[26, [[4, 43], [1, 44]]]
] as const;

const ALIGNMENT = [[], [6, 18], [6, 22], [6, 26], [6, 30], [6, 34], [6, 22, 38], [6, 24, 42], [6, 26, 46], [6, 28, 50]];

function alignmentCentres(version: number): (readonly [number, number])[] {
	const positions = ALIGNMENT[version - 1]!;
	const last = positions.length - 1;
	return positions.flatMap((cx, i) =>
		positions.flatMap((cy, j) => ((i === 0 && j === 0) || (i === 0 && j === last) || (i === last && j === 0) ? [] : [[cx, cy] as const]))
	);
}

function gfMultiply(x: number, y: number): number {
	let z = 0;
	for (let i = 7; i >= 0; i--) {
		z = (z << 1) ^ ((z >>> 7) * 0x11d);
		z ^= ((y >>> i) & 1) * x;
	}
	return z;
}

function reedSolomon(data: number[], degree: number): number[] {
	const divisor = new Array<number>(degree).fill(0);
	divisor[degree - 1] = 1;
	let root = 1;
	for (let i = 0; i < degree; i++) {
		for (let j = 0; j < degree; j++) {
			divisor[j] = gfMultiply(divisor[j]!, root);
			if (j + 1 < degree) divisor[j]! ^= divisor[j + 1]!;
		}
		root = gfMultiply(root, 2);
	}
	const result = new Array<number>(degree).fill(0);
	for (const byte of data) {
		const factor = byte ^ result.shift()!;
		result.push(0);
		divisor.forEach((coefficient, i) => (result[i]! ^= gfMultiply(coefficient, factor)));
	}
	return result;
}

function dataCapacity(version: number): number {
	return BLOCKS[version - 1]![1].reduce((sum, [count, length]) => sum + count * length, 0);
}

function codewords(bytes: Uint8Array, version: number): number[] {
	const bits: number[] = [];
	const push = (value: number, length: number) => {
		for (let i = length - 1; i >= 0; i--) bits.push((value >>> i) & 1);
	};
	push(0b0100, 4);
	push(bytes.length, version < 10 ? 8 : 16);
	for (const byte of bytes) push(byte, 8);
	const capacityBits = dataCapacity(version) * 8;
	push(0, Math.min(4, capacityBits - bits.length));
	push(0, (8 - (bits.length % 8)) % 8);
	for (let pad = 0xec; bits.length < capacityBits; pad ^= 0xec ^ 0x11) push(pad, 8);
	const data: number[] = [];
	for (let i = 0; i < bits.length; i += 8) data.push(parseInt(bits.slice(i, i + 8).join(''), 2));

	const [eccLength, groups] = BLOCKS[version - 1]!;
	const dataBlocks: number[][] = [];
	let offset = 0;
	for (const [count, length] of groups) {
		for (let i = 0; i < count; i++) {
			dataBlocks.push(data.slice(offset, offset + length));
			offset += length;
		}
	}
	const eccBlocks = dataBlocks.map((block) => reedSolomon(block, eccLength));
	const result: number[] = [];
	const longest = Math.max(...dataBlocks.map((block) => block.length));
	for (let i = 0; i < longest; i++) for (const block of dataBlocks) if (i < block.length) result.push(block[i]!);
	for (let i = 0; i < eccLength; i++) for (const block of eccBlocks) result.push(block[i]!);
	return result;
}

function penalty(m: QrMatrix): number {
	const size = m.length;
	let total = 0;
	let dark = 0;
	const lines = [...m, ...m.map((_, x) => m.map((row) => row[x]!))];
	for (const line of lines) {
		let run = 1;
		for (let i = 1; i <= size; i++) {
			if (i < size && line[i] === line[i - 1]) run++;
			else {
				if (run >= 5) total += 3 + run - 5;
				run = 1;
			}
		}
		const text = line.map((cell) => (cell ? '1' : '0')).join('');
		for (const pattern of ['10111010000', '00001011101']) {
			for (let at = text.indexOf(pattern); at >= 0; at = text.indexOf(pattern, at + 1)) total += 40;
		}
	}
	for (let y = 0; y < size; y++) {
		for (let x = 0; x < size; x++) {
			if (m[y]![x]) dark++;
			if (x + 1 < size && y + 1 < size && m[y]![x] === m[y]![x + 1] && m[y]![x] === m[y + 1]![x] && m[y]![x] === m[y + 1]![x + 1]) total += 3;
		}
	}
	const cells = size * size;
	return total + (Math.ceil(Math.abs(dark * 20 - cells * 10) / cells) - 1) * 10;
}

const MASKS: ((x: number, y: number) => boolean)[] = [
	(x, y) => (x + y) % 2 === 0,
	(_, y) => y % 2 === 0,
	(x) => x % 3 === 0,
	(x, y) => (x + y) % 3 === 0,
	(x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0,
	(x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
	(x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
	(x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0
];

/** Byte-mode QR code at error correction level M, versions 1-10 (up to 213 bytes). */
export function qrMatrix(text: string): QrMatrix {
	const bytes = new TextEncoder().encode(text);
	const version = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].find((v) => bytes.length * 8 + 4 + (v < 10 ? 8 : 16) <= dataCapacity(v) * 8);
	if (!version) throw new RangeError('QR payload is too long');
	const size = 17 + 4 * version;
	const m: QrMatrix = Array.from({ length: size }, () => new Array<boolean>(size).fill(false));
	const reserved: boolean[][] = Array.from({ length: size }, () => new Array<boolean>(size).fill(false));
	const set = (x: number, y: number, dark: boolean) => {
		if (x < 0 || y < 0 || x >= size || y >= size) return;
		m[y]![x] = dark;
		reserved[y]![x] = true;
	};

	for (let i = 0; i < size; i++) {
		set(6, i, i % 2 === 0);
		set(i, 6, i % 2 === 0);
	}
	for (const [cx, cy] of [[3, 3], [size - 4, 3], [3, size - 4]] as const) {
		for (let dy = -4; dy <= 4; dy++) {
			for (let dx = -4; dx <= 4; dx++) {
				const ring = Math.max(Math.abs(dx), Math.abs(dy));
				set(cx + dx, cy + dy, ring !== 2 && ring !== 4);
			}
		}
	}
	for (const [cx, cy] of alignmentCentres(version)) {
		for (let dy = -2; dy <= 2; dy++) for (let dx = -2; dx <= 2; dx++) set(cx + dx, cy + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
	}

	const drawFormat = (mask: number) => {
		const data = mask;
		let rem = data;
		for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >>> 9) * 0x537);
		const bits = ((data << 10) | rem) ^ 0x5412;
		const bit = (i: number) => ((bits >>> i) & 1) !== 0;
		for (let i = 0; i <= 5; i++) set(8, i, bit(i));
		set(8, 7, bit(6));
		set(8, 8, bit(7));
		set(7, 8, bit(8));
		for (let i = 9; i < 15; i++) set(14 - i, 8, bit(i));
		for (let i = 0; i < 8; i++) set(size - 1 - i, 8, bit(i));
		for (let i = 8; i < 15; i++) set(8, size - 15 + i, bit(i));
		set(8, size - 8, true);
	};
	drawFormat(0);
	if (version >= 7) {
		let rem = version;
		for (let i = 0; i < 12; i++) rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25);
		const bits = (version << 12) | rem;
		for (let i = 0; i < 18; i++) {
			const dark = ((bits >>> i) & 1) !== 0;
			const a = size - 11 + (i % 3);
			const b = Math.floor(i / 3);
			set(a, b, dark);
			set(b, a, dark);
		}
	}

	const data = codewords(bytes, version);
	let bit = 0;
	for (let right = size - 1; right >= 1; right -= 2) {
		if (right === 6) right = 5;
		for (let vert = 0; vert < size; vert++) {
			for (let j = 0; j < 2; j++) {
				const x = right - j;
				const y = ((right + 1) & 2) === 0 ? size - 1 - vert : vert;
				if (!reserved[y]![x] && bit < data.length * 8) {
					m[y]![x] = ((data[bit >>> 3]! >>> (7 - (bit & 7))) & 1) !== 0;
					bit++;
				}
			}
		}
	}

	const applyMask = (mask: number) => {
		for (let y = 0; y < size; y++) for (let x = 0; x < size; x++) if (!reserved[y]![x] && MASKS[mask]!(x, y)) m[y]![x] = !m[y]![x];
	};
	let best = 0;
	let bestScore = Infinity;
	for (let mask = 0; mask < 8; mask++) {
		applyMask(mask);
		drawFormat(mask);
		const score = penalty(m);
		if (score < bestScore) {
			best = mask;
			bestScore = score;
		}
		applyMask(mask);
	}
	applyMask(best);
	drawFormat(best);
	return m;
}

export const QR_PLATE = '#ffffff';
export const QR_INK = '#0b0d12';

function parseHex(color: string): [number, number, number] | null {
	const match = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(color.trim());
	if (!match) return null;
	const hex = match[1]!.length === 3 ? [...match[1]!].map((c) => c + c).join('') : match[1]!;
	return [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16)) as [number, number, number];
}

function luminance([r, g, b]: [number, number, number]): number {
	const [lr, lg, lb] = [r, g, b].map((v) => {
		const s = v / 255;
		return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
	}) as [number, number, number];
	return 0.2126 * lr + 0.7152 * lg + 0.0722 * lb;
}

export function contrastRatio(a: [number, number, number], b: [number, number, number]): number {
	const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x) as [number, number];
	return (hi + 0.05) / (lo + 0.05);
}

const hex = (rgb: number[]) => `#${rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')}`;

/** The brand accent, darkened toward the ink until it reads 4.5:1 on the plate; the ink when unparseable. */
export function readableAccent(accent: string | undefined, plate = QR_PLATE, ink = QR_INK): string {
	const rgb = accent ? parseHex(accent) : null;
	const plateRgb = parseHex(plate);
	const inkRgb = parseHex(ink);
	if (!rgb || !plateRgb || !inkRgb) return ink;
	for (let mix = 0; mix <= 1; mix += 0.05) {
		const candidate = rgb.map((v, i) => v + (inkRgb[i]! - v) * mix);
		if (contrastRatio(candidate as [number, number, number], plateRgb) >= 4.5) return hex(candidate);
	}
	return ink;
}

export type QrSvgOptions = { accent?: string; size?: number; label?: string };

/**
 * NNTune's own QR design: round dots, rounded finder eyes with an accent centre, on a light plate with a 3-module
 * quiet zone. The finder and alignment patterns stay ring-shaped because scanners locate them by their 1:1:3:1:1 runs.
 */
export function qrSvg(matrix: QrMatrix, { accent, size = 512, label = 'QR code' }: QrSvgOptions = {}): string {
	const n = matrix.length;
	const quiet = 3;
	const span = n + quiet * 2;
	const eyes = [[0, 0], [n - 7, 0], [0, n - 7]] as const;
	const alignments = alignmentCentres((n - 17) / 4).map(([cx, cy]) => [cx - 2, cy - 2] as const);
	const inPattern = (x: number, y: number) =>
		eyes.some(([ex, ey]) => x >= ex && x < ex + 7 && y >= ey && y < ey + 7) ||
		alignments.some(([ax, ay]) => x >= ax && x < ax + 5 && y >= ay && y < ay + 5);
	const radius = 0.45;
	let dots = '';
	for (let y = 0; y < n; y++) {
		for (let x = 0; x < n; x++) {
			if (!matrix[y]![x] || inPattern(x, y)) continue;
			dots += `M${x + quiet + 0.5 - radius} ${y + quiet + 0.5}a${radius} ${radius} 0 1 0 ${radius * 2} 0a${radius} ${radius} 0 1 0 ${-radius * 2} 0`;
		}
	}
	const centre = readableAccent(accent);
	const eyeShapes = eyes
		.map(([ex, ey]) => {
			const x = ex + quiet;
			const y = ey + quiet;
			return `<rect x="${x + 0.5}" y="${y + 0.5}" width="6" height="6" rx="1.8" fill="none" stroke="${QR_INK}" stroke-width="1"/><rect x="${x + 2}" y="${y + 2}" width="3" height="3" rx="1" fill="${centre}"/>`;
		})
		.join('');
	const alignmentShapes = alignments
		.map(([ax, ay]) => {
			const x = ax + quiet;
			const y = ay + quiet;
			return `<rect x="${x + 0.5}" y="${y + 0.5}" width="4" height="4" rx="1" fill="none" stroke="${QR_INK}" stroke-width="1"/><rect x="${x + 2}" y="${y + 2}" width="1" height="1" rx="0.3" fill="${QR_INK}"/>`;
		})
		.join('');
	return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${span} ${span}" width="${size}" height="${size}" role="img" aria-label="${label.replace(/[&"<>]/g, '')}"><rect width="${span}" height="${span}" rx="2" fill="${QR_PLATE}"/><path d="${dots}" fill="${QR_INK}"/>${eyeShapes}${alignmentShapes}</svg>`;
}

export async function qrPngBlob(svg: string, pixels = 1024): Promise<Blob> {
	const image = new Image();
	image.decoding = 'async';
	image.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
	await image.decode();
	const canvas = document.createElement('canvas');
	canvas.width = canvas.height = pixels;
	const context = canvas.getContext('2d');
	if (!context) throw new Error('Canvas is unavailable');
	context.drawImage(image, 0, 0, pixels, pixels);
	return new Promise((resolve, reject) => canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error('Could not encode the image'))), 'image/png'));
}
