import type { Track } from './queue.js';

export const DEFAULT_RADIO_SEED = 1;

export function parseRadioSeed(raw: string | null): number {
	const decimal = raw?.trim();
	if (!decimal || !/^[+-]?\d+$/.test(decimal)) return DEFAULT_RADIO_SEED;
	const parsed = Number(decimal);
	return Number.isSafeInteger(parsed) ? parsed : DEFAULT_RADIO_SEED;
}

function seededRandom(seed: number): () => number {
	let state = seed >>> 0;
	return () => {
		state = (state + 0x6d2b79f5) >>> 0;
		let t = state;
		t = Math.imul(t ^ (t >>> 15), t | 1);
		t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
		return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
	};
}

export function createRadioOrder(tracks: readonly Track[], seed: number): Track[] {
	const order = [...tracks];
	const random = seededRandom(seed);
	for (let i = order.length - 1; i > 0; i -= 1) {
		const j = Math.floor(random() * (i + 1));
		const current = order[i]!;
		order[i] = order[j]!;
		order[j] = current;
	}
	return order;
}
