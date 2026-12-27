export const LEVEL_TARGET_DB = -16;
export const LEVEL_MAX_BOOST_DB = 9;
export const LEVEL_MAX_CUT_DB = 12;
export const LEVEL_WINDOW_SECONDS = 20;
export const LEVEL_SETTLE_SECONDS = 4;
export const LEVEL_SILENCE_DB = -55;

export const dbToGain = (db: number) => 10 ** (db / 20);
export const meanSquareToDb = (meanSquare: number) => (meanSquare > 0 ? 10 * Math.log10(meanSquare) : -Infinity);

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

/** Gain a Web Audio compressor adds on its own: 0.6 times the cut it would make to a full-scale input (zero knee). */
export function limiterMakeupDb(thresholdDb: number, ratio: number): number {
	return -0.6 * (thresholdDb - thresholdDb / ratio) || 0;
}

export function levelGainDb(measuredDb: number): number {
	if (!Number.isFinite(measuredDb)) return 0;
	return clamp(LEVEL_TARGET_DB - measuredDb, -LEVEL_MAX_CUT_DB, LEVEL_MAX_BOOST_DB);
}

export function createLoudnessMeter() {
	let energy = 0;
	let seconds = 0;
	return {
		push(meanSquare: number, duration: number): void {
			if (!(duration > 0) || seconds >= LEVEL_WINDOW_SECONDS) return;
			if (!(meanSquare > 0) || meanSquareToDb(meanSquare) < LEVEL_SILENCE_DB) return;
			const measuredDuration = Math.min(duration, LEVEL_WINDOW_SECONDS - seconds);
			energy += meanSquare * measuredDuration;
			seconds += measuredDuration;
		},
		get seconds() { return seconds; },
		get db(): number | null { return seconds > 0 ? meanSquareToDb(energy / seconds) : null; }
	};
}

export function levelTargetDb(meter: { readonly db: number | null; readonly seconds: number }, startDb: number): number {
	if (meter.db === null) return startDb;
	const weight = clamp(meter.seconds / LEVEL_SETTLE_SECONDS, 0, 1);
	return startDb + (levelGainDb(meter.db) - startDb) * weight;
}

export function equalPowerCurve(direction: 'in' | 'out', points = 64): Float32Array {
	const curve = new Float32Array(points);
	for (let i = 0; i < points; i++) {
		const x = i / (points - 1);
		curve[i] = direction === 'in' ? Math.sin(x * Math.PI / 2) : Math.cos(x * Math.PI / 2);
	}
	return curve;
}
