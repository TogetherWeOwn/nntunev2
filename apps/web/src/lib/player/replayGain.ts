export const LEVELING_STORAGE_KEY = 'nntune.leveling.enabled';

export interface LevelingTags {
	trackGainDb?: unknown;
	albumGainDb?: unknown;
	trackPeak?: unknown;
	albumPeak?: unknown;
}

export interface GainNodeLike {
	gain: { value: number };
}

export interface StorageLike {
	getItem(key: string): string | null;
	setItem(key: string, value: string): void;
}

export interface LevelingOptions {
	enabled: boolean;
	preampDb?: number;
}

const GAIN_TEXT_PATTERN = /^\s*([+-]?(?:\d+(?:\.\d+)?|\.\d+))\s*(?:db)?\s*$/i;

export function parseGainDb(value: unknown): number | null {
	if (typeof value === 'number') {
		return Number.isFinite(value) ? value : null;
	}
	if (typeof value !== 'string') {
		return null;
	}
	const match = GAIN_TEXT_PATTERN.exec(value);
	if (match === null || match[1] === undefined) {
		return null;
	}
	const parsed = Number(match[1]);
	return Number.isFinite(parsed) ? parsed : null;
}

export function gainDbToLinear(db: number): number {
	return Math.pow(10, db / 20);
}

function parsePeak(value: unknown): number | null {
	const parsed = typeof value === 'number' ? value : typeof value === 'string' ? Number(value.trim()) : NaN;
	if (!Number.isFinite(parsed) || parsed <= 0) {
		return null;
	}
	return parsed;
}

export function applyClippingGuard(linear: number, peak: unknown): number {
	const parsed = parsePeak(peak);
	if (parsed === null) {
		return linear;
	}
	if (parsed * linear > 1) {
		return 1 / parsed;
	}
	return linear;
}

export function resolveTrackLinearGain(tags: LevelingTags, opts: LevelingOptions): number {
	if (!opts.enabled) {
		return 1;
	}
	const tagDb = parseGainDb(tags.trackGainDb) ?? parseGainDb(tags.albumGainDb) ?? 0;
	const preampDb = typeof opts.preampDb === 'number' && Number.isFinite(opts.preampDb) ? opts.preampDb : 0;
	const linear = gainDbToLinear(tagDb + preampDb);
	const peak = parsePeak(tags.trackPeak) ?? parsePeak(tags.albumPeak);
	const resolved = applyClippingGuard(linear, peak);
	// AudioParam values must survive conversion to a finite, nonzero float.
	const nativeGain = Math.fround(resolved);
	return Number.isFinite(nativeGain) && nativeGain > 0 ? resolved : 1;
}

export function applyGainToNode(node: GainNodeLike, linear: number): void {
	node.gain.value = linear;
}

const STORED_OFF = '0';

export function loadLevelingEnabled(storage: StorageLike | null | undefined): boolean {
	if (storage === null || storage === undefined) {
		return true;
	}
	try {
		return storage.getItem(LEVELING_STORAGE_KEY) !== STORED_OFF;
	} catch {
		return true;
	}
}

export function saveLevelingEnabled(
	storage: StorageLike | null | undefined,
	enabled: boolean
): void {
	if (storage === null || storage === undefined) {
		return;
	}
	try {
		storage.setItem(LEVELING_STORAGE_KEY, enabled ? '1' : STORED_OFF);
	} catch {}
}
