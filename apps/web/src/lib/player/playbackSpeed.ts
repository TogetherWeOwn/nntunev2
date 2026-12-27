export const MIN_PLAYBACK_SPEED = 0.5;
export const MAX_PLAYBACK_SPEED = 2;
export const DEFAULT_PLAYBACK_SPEED = 1;
export const PLAYBACK_SPEED_STORAGE_KEY = 'nntune:playback-speed:v1';

export function clampPlaybackSpeed(rate: number): number {
	if (!Number.isFinite(rate)) return DEFAULT_PLAYBACK_SPEED;
	return Math.min(MAX_PLAYBACK_SPEED, Math.max(MIN_PLAYBACK_SPEED, rate));
}

export function parsePlaybackSpeed(raw: string | null): number {
	if (raw === null) return DEFAULT_PLAYBACK_SPEED;
	const decimal = raw.trim();
	if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(decimal)) return DEFAULT_PLAYBACK_SPEED;
	return clampPlaybackSpeed(Number(decimal));
}

type RateTarget = { playbackRate: number };

export interface PlaybackSpeedDeps {
	storage: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
	audio: () => RateTarget | null | undefined;
	storageKey?: string;
}

export interface PlaybackSpeed {
	current(): number;
	set(rate: number): number;
	apply(): number;
	observeNativeRate(element: RateTarget): number | undefined;
	adoptNativeRate(rate: number): number;
}

export function createPlaybackSpeed({
	storage,
	audio,
	storageKey = PLAYBACK_SPEED_STORAGE_KEY
}: PlaybackSpeedDeps): PlaybackSpeed {
	let lastSaved: string | null | undefined;
	let liveRate = DEFAULT_PLAYBACK_SPEED;
	let lastVerified: { element: RateTarget; rate: number } | undefined;
	try {
		lastSaved = storage.getItem(storageKey);
		liveRate = parsePlaybackSpeed(lastSaved);
	} catch {}

	let restoreRate = liveRate;

	function remember(rate: number, restoring = false): void {
		restoreRate = rate;
		try {
			if (restoring && (lastSaved === undefined || storage.getItem(storageKey) !== lastSaved)) {
				return;
			}
			const saved = String(clampPlaybackSpeed(rate));
			storage.setItem(storageKey, saved);
			lastSaved = saved;
		} catch {}
	}

	function readCurrentRate(element: RateTarget): number | undefined {
		if (audio() !== element) return;
		const rate = element.playbackRate;
		if (Number.isFinite(rate) && audio() === element) return rate;
	}

	function writeAndVerify(request: number, restoring = false): number {
		try {
			const element = audio();
			if (!element) {
				lastVerified = undefined;
				if (!restoring) {
					liveRate = clampPlaybackSpeed(request);
					remember(liveRate);
				}
				return liveRate;
			}
			let writeThrew = false;
			try {
				element.playbackRate = clampPlaybackSpeed(request);
			} catch {
				writeThrew = true;
			}
			const rate = readCurrentRate(element);
			if (rate !== undefined) {
				lastVerified = { element, rate };
				liveRate = rate;
				if (!writeThrew) remember(rate, restoring);
			}
		} catch {}
		return liveRate;
	}

	function adoptNativeRate(rate: number): number {
		if (Number.isFinite(rate)) {
			liveRate = rate;
			remember(rate);
		}
		return clampPlaybackSpeed(liveRate);
	}

	return {
		current() {
			return clampPlaybackSpeed(liveRate);
		},
		set(rate: number) {
			return writeAndVerify(rate);
		},
		apply() {
			return writeAndVerify(restoreRate, true);
		},
		observeNativeRate(element: RateTarget) {
			try {
				const rate = readCurrentRate(element);
				if (rate === undefined) return;
				if (lastVerified?.element === element && lastVerified.rate === rate) return;
				lastVerified = { element, rate };
				adoptNativeRate(rate);
				return rate;
			} catch {}
		},
		adoptNativeRate
	};
}
