import { expect, test } from 'vitest';
import {
	createLoudnessMeter, dbToGain, equalPowerCurve, LEVEL_MAX_BOOST_DB, LEVEL_MAX_CUT_DB, LEVEL_TARGET_DB, LEVEL_WINDOW_SECONDS,
	levelGainDb, levelTargetDb, limiterMakeupDb, meanSquareToDb
} from './audioGraphMath.js';

test('a track is moved toward the target and the move is capped', () => {
	expect(levelGainDb(LEVEL_TARGET_DB)).toBeCloseTo(0);
	expect(levelGainDb(-20)).toBeCloseTo(4);
	expect(levelGainDb(-8)).toBeCloseTo(-8);
	expect(levelGainDb(-60)).toBe(LEVEL_MAX_BOOST_DB);
	expect(levelGainDb(0)).toBe(-LEVEL_MAX_CUT_DB);
	expect(levelGainDb(Number.NaN)).toBe(0);
});

test('silence and audio past the measuring window do not move the loudness', () => {
	const meter = createLoudnessMeter();
	meter.push(0, 5);
	meter.push(dbToGain(-70) ** 2, 5);
	expect(meter.db).toBeNull();
	meter.push(dbToGain(-20) ** 2, 10);
	expect(meter.db).toBeCloseTo(-20, 3);
	meter.push(dbToGain(-20) ** 2, LEVEL_WINDOW_SECONDS);
	meter.push(dbToGain(-6) ** 2, 10);
	expect(meter.seconds).toBe(LEVEL_WINDOW_SECONDS);
	expect(meter.db).toBeCloseTo(-20, 3);
});

test('splitting an interval at the measuring window boundary preserves loudness', () => {
	const whole = createLoudnessMeter(), split = createLoudnessMeter();
	whole.push(0.01, 19.95);
	whole.push(0.25, 0.1);
	split.push(0.01, 19.95);
	split.push(0.25, 0.05);
	split.push(0.25, 0.05);
	expect(whole.seconds).toBe(LEVEL_WINDOW_SECONDS);
	expect(split.seconds).toBe(LEVEL_WINDOW_SECONDS);
	expect(whole.db).toBeCloseTo(split.db!, 10);
});

test('a new track starts at the previous gain and takes over as it is heard', () => {
	const meter = createLoudnessMeter();
	expect(levelTargetDb(meter, -5)).toBe(-5);
	meter.push(dbToGain(-26) ** 2, 1);
	const early = levelTargetDb(meter, -5);
	meter.push(dbToGain(-26) ** 2, 5);
	const settled = levelTargetDb(meter, -5);
	expect(early).toBeGreaterThan(-5);
	expect(early).toBeLessThan(settled);
	expect(settled).toBe(LEVEL_MAX_BOOST_DB);
});

test('the two sides of an equal-power fade always carry the same total power', () => {
	const out = equalPowerCurve('out'), into = equalPowerCurve('in');
	expect([out[0], into[0], out.at(-1), into.at(-1)].map((value) => Math.round(value! * 1e6) / 1e6)).toEqual([1, 0, 0, 1]);
	for (let i = 0; i < out.length; i++) expect(out[i]! ** 2 + into[i]! ** 2).toBeCloseTo(1, 5);
});

function renderedLevel(rmsDb: number, startDb: number, normalise: boolean): number {
	const rate = 22_050, tau = 0.8, hop = 0.1, window = 1024;
	const amplitude = dbToGain(rmsDb) * Math.SQRT2;
	const partials = [[220, 0.6], [330, 0.45], [880, 0.3], [1760, 0.15]];
	const norm = Math.sqrt(partials.reduce((sum, [, share]) => sum + share! ** 2, 0));
	const sample = (t: number) => partials.reduce((sum, [hz, share]) => sum + share! * Math.sin(2 * Math.PI * hz! * t), 0) / norm
		* amplitude * (0.75 + 0.25 * Math.sin(2 * Math.PI * 0.7 * t));
	const meter = createLoudnessMeter();
	let gain = dbToGain(startDb), power = 0, count = 0;
	for (let t = 0; t < 12; t += hop) {
		let sum = 0;
		for (let i = 0; i < window; i++) sum += sample(t + i / rate) ** 2;
		meter.push(sum / window, hop);
		const target = normalise ? dbToGain(levelTargetDb(meter, startDb)) : 1;
		gain = target + (gain - target) * Math.exp(-hop / tau);
		if (t >= 8) { power += sum / window * gain ** 2; count++; }
	}
	return meanSquareToDb(power / count);
}

test('normalising brings very different tracks within half a dB of each other', () => {
	const levels = [-22, -17, -9];
	const spread = (values: number[]) => Math.max(...values) - Math.min(...values);
	const off = levels.map((db) => renderedLevel(db, 0, false));
	const on = levels.map((db) => renderedLevel(db, 0, true));
	expect(spread(off)).toBeGreaterThan(12);
	expect(spread(on)).toBeLessThan(0.5);
	expect(renderedLevel(-27, 0, true)).toBeCloseTo(renderedLevel(-27, 0, false) + LEVEL_MAX_BOOST_DB, 0);
	expect(renderedLevel(-22, -8, true)).toBeCloseTo(on[0]!, 0);
});

test('the make-up gain a compressor adds is predicted from its threshold and ratio', () => {
	// Measured in Chromium: the limiter at -3 dB and 20:1 lifted a levelled track by 1.7 dB.
	expect(limiterMakeupDb(-3, 20)).toBeCloseTo(1.71, 2);
	expect(limiterMakeupDb(0, 1)).toBe(0);
});
