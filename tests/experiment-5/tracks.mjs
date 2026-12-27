import { makeFlac } from './flac.mjs';

const SHAPES = {
	short: { seconds: 25, noiseShare: 0.63, seed: 1 },
	quiet: { seconds: 240, noiseShare: 0.2, seed: 2 },
	usual: { seconds: 240, noiseShare: 0.63, seed: 3 },
	cd: { seconds: 240, seed: 4 },
	hires: { seconds: 120, rate: 96_000, bits: 24, seed: 5 },
	long: { seconds: 600, noiseShare: 0.63, seed: 6 },
};

export const tracks = Object.fromEntries(Object.entries(SHAPES).map(([name, shape]) => [name, makeFlac(shape)]));
