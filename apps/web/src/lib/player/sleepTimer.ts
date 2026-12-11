export type SleepTimerMode =
	| { kind: 'duration'; ms: number }
	| { kind: 'end-of-track' }
	| { kind: 'stop-after-tracks'; count: number };

export interface SleepTimerDeps {
	now: () => number;
	onFire: () => void;
}

export type SleepTimerProgress =
	| { kind: 'duration'; remainingMs: number }
	| { kind: 'end-of-track' }
	| { kind: 'stop-after-tracks'; remainingTracks: number };

export interface SleepTimer {
	readonly mode: SleepTimerMode | null;
	readonly tracksElapsed: number;
	readonly progress: SleepTimerProgress | null;
	start(mode: SleepTimerMode): void;
	cancel(): void;
	tick(nowMs?: number): boolean;
	trackEnded(): boolean;
}

function validateMode(mode: SleepTimerMode): void {
	if (mode.kind === 'duration') {
		if (!Number.isFinite(mode.ms) || mode.ms <= 0) {
			throw new RangeError(`sleep duration must be a positive finite ms value, got ${mode.ms}`);
		}
	} else if (mode.kind === 'stop-after-tracks') {
		if (!Number.isInteger(mode.count) || mode.count < 1) {
			throw new RangeError(`stop-after count must be an integer >= 1, got ${mode.count}`);
		}
	}
}

export function createSleepTimer({ now, onFire }: SleepTimerDeps): SleepTimer {
	let mode: SleepTimerMode | null = null;
	let armedAt = 0;
	let tracksElapsed = 0;

	function fire(): void {
		mode = null;
		onFire();
	}

	return {
		get mode() {
			return mode;
		},
		get tracksElapsed() {
			return tracksElapsed;
		},
		get progress(): SleepTimerProgress | null {
			if (mode === null) return null;
			if (mode.kind === 'duration') {
				return { kind: 'duration', remainingMs: Math.max(0, armedAt + mode.ms - now()) };
			}
			if (mode.kind === 'end-of-track') return { kind: 'end-of-track' };
			return {
				kind: 'stop-after-tracks',
				remainingTracks: Math.max(0, mode.count - tracksElapsed)
			};
		},
		start(next: SleepTimerMode) {
			validateMode(next);
			mode = next;
			armedAt = now();
			tracksElapsed = 0;
		},
		cancel() {
			mode = null;
		},
		tick(nowMs: number = now()) {
			if (mode?.kind !== 'duration') return false;
			if (nowMs >= armedAt + mode.ms) {
				fire();
				return true;
			}
			return false;
		},
		trackEnded() {
			if (mode === null || mode.kind === 'duration') return false;
			tracksElapsed += 1;
			if (mode.kind === 'end-of-track' || tracksElapsed >= mode.count) {
				fire();
				return true;
			}
			return false;
		}
	};
}
