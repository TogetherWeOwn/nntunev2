/** Level normalisation and crossfade maths for the audio graph. Pure, so the tuning is testable without a browser. */

/** dBFS RMS that every track is levelled toward. Typical masters sit between -24 and -8. */
export const LEVEL_TARGET_DB = -16;
export const LEVEL_MAX_BOOST_DB = 9;
export const LEVEL_MAX_CUT_DB = 12;
/** Audible seconds of a track that are measured. Later audio does not move the gain. */
export const LEVEL_WINDOW_SECONDS = 20;
/** Audible seconds before the measured gain fully replaces the previous track's gain. */
export const LEVEL_SETTLE_SECONDS = 4;
/** Frames quieter than this are silence between sounds, not part of the loudness. */
export const LEVEL_SILENCE_DB = -55;

export const dbToGain = (db: number) => 10 ** (db / 20);
export const meanSquareToDb = (meanSquare: number) => (meanSquare > 0 ? 10 * Math.log10(meanSquare) : -Infinity);

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

/** Gain a Web Audio compressor adds on its own: 0.6 times the cut it would make to a full-scale input (zero knee). */
export function limiterMakeupDb(thresholdDb: number, ratio: number): number {
	return -0.6 * (thresholdDb - thresholdDb / ratio) || 0;
}

/** The gain, in dB, that moves a track measured at `measuredDb` onto the target, within the caps. */
export function levelGainDb(measuredDb: number): number {
	if (!Number.isFinite(measuredDb)) return 0;
	return clamp(LEVEL_TARGET_DB - measuredDb, -LEVEL_MAX_CUT_DB, LEVEL_MAX_BOOST_DB);
}

/** Running loudness of one track's first audible seconds. */
export function createLoudnessMeter() {
	let energy = 0;
	let seconds = 0;
	return {
		/** `meanSquare` is the frame's mean squared sample (volume already divided out); `duration` is the media time it stands for. */
		push(meanSquare: number, duration: number): void {
			if (!(duration > 0) || seconds >= LEVEL_WINDOW_SECONDS) return;
			if (!(meanSquare > 0) || meanSquareToDb(meanSquare) < LEVEL_SILENCE_DB) return;
			energy += meanSquare * duration;
			seconds += duration;
		},
		get seconds() { return seconds; },
		get db(): number | null { return seconds > 0 ? meanSquareToDb(energy / seconds) : null; }
	};
}

/**
 * The gain to ease toward now. It starts at the previous track's gain, so a new track never jumps,
 * and gives way to the track's own gain as audible seconds accumulate.
 */
export function levelTargetDb(meter: { readonly db: number | null; readonly seconds: number }, startDb: number): number {
	if (meter.db === null) return startDb;
	const weight = clamp(meter.seconds / LEVEL_SETTLE_SECONDS, 0, 1);
	return startDb + (levelGainDb(meter.db) - startDb) * weight;
}

/** Gain curve for one side of an equal-power crossfade: the two sides always sum to constant power. */
export function equalPowerCurve(direction: 'in' | 'out', points = 64): Float32Array {
	const curve = new Float32Array(points);
	for (let i = 0; i < points; i++) {
		const x = i / (points - 1);
		curve[i] = direction === 'in' ? Math.sin(x * Math.PI / 2) : Math.cos(x * Math.PI / 2);
	}
	return curve;
}
