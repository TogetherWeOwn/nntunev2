import { describe, expect, it } from 'vitest';
import {
	clampPlaybackSpeed,
	createPlaybackSpeed,
	DEFAULT_PLAYBACK_SPEED,
	PLAYBACK_SPEED_STORAGE_KEY,
	parsePlaybackSpeed
} from './playbackSpeed.js';

type RateHolder = { playbackRate: number };

function fakeStorage(initial: Record<string, string> = {}) {
	const map = new Map(Object.entries(initial));
	return {
		getItem: (key: string) => map.get(key) ?? null,
		setItem: (key: string, value: string) => void map.set(key, value),
		removeItem: (key: string) => void map.delete(key)
	};
}

function throwingStorage() {
	return {
		getItem: (_key: string): string | null => {
			throw new Error('storage unavailable');
		},
		setItem: (_key: string, _value: string): void => {
			throw new Error('storage unavailable');
		},
		removeItem: (_key: string): void => {
			throw new Error('storage unavailable');
		}
	};
}

function rejectingAudio(rate = 1): RateHolder {
	return Object.defineProperty({} as RateHolder, 'playbackRate', {
		configurable: true,
		enumerable: true,
		get: () => rate,
		set: (_value: number) => {}
	});
}

function throwingSetterAudio(rate = 1): RateHolder {
	return Object.defineProperty({} as RateHolder, 'playbackRate', {
		configurable: true,
		enumerable: true,
		get: () => rate,
		set: (_value: number) => {
			throw new Error('rate setter unavailable');
		}
	});
}

function nonfiniteGetterAudio(reading: number): RateHolder {
	return Object.defineProperty({} as RateHolder, 'playbackRate', {
		configurable: true,
		enumerable: true,
		get: () => reading,
		set: (_value: number) => {}
	});
}

describe('rate truth: non-preset and boundary parsing', () => {
	it('[RATETRUTH-U01] preserves the non-preset rate 1.3 instead of snapping to a preset', () => {
		expect(parsePlaybackSpeed('1.3')).toBe(1.3);
		expect(clampPlaybackSpeed(1.3)).toBe(1.3);
		expect(parsePlaybackSpeed('1.3')).not.toBe(1.25);
		expect(parsePlaybackSpeed('1.3')).not.toBe(1.5);

		const storage = fakeStorage();
		const audio: RateHolder = { playbackRate: 1 };
		const speed = createPlaybackSpeed({ storage, audio: () => audio });
		expect(speed.set(1.3)).toBe(1.3);
		expect(audio.playbackRate).toBe(1.3);
		expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).toBe('1.3');

		const reloaded = createPlaybackSpeed({ storage, audio: () => ({ playbackRate: 1 }) });
		expect(reloaded.current()).toBe(1.3);
	});
});

describe('rate truth: rejected, clamped and throwing media', () => {
	it('[RATETRUTH-U03] set with a throwing media setter keeps the last-known rate and never throws', () => {
		const storage = fakeStorage();
		const audio = throwingSetterAudio(1);
		const speed = createPlaybackSpeed({ storage, audio: () => audio });
		expect(speed.current()).toBe(1);

		expect(() => speed.set(1.5)).not.toThrow();
		expect(speed.current()).toBe(1);
		expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).toBeNull();
		expect(audio.playbackRate).toBe(1);
	});

	it('[RATETRUTH-U04] set rejected by media reads back the actual rate and never persists the request', () => {
		const storage = fakeStorage();
		const audio = rejectingAudio(1);
		const speed = createPlaybackSpeed({ storage, audio: () => audio });

		expect(speed.set(1.5)).toBe(1);
		expect(speed.current()).toBe(1);
		expect(audio.playbackRate).toBe(1);
		expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).toBe('1');
		expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).not.toBe('1.5');
	});

	it('[RATETRUTH-U07] a non-finite native reading never poisons the persisted preference', () => {
		for (const reading of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
			const storage = fakeStorage({ [PLAYBACK_SPEED_STORAGE_KEY]: '1.25' });
			const audio = nonfiniteGetterAudio(reading);
			const speed = createPlaybackSpeed({ storage, audio: () => audio });
			expect(speed.current()).toBe(1.25);

			expect(speed.set(1.5)).toBe(1.25);
			expect(speed.current()).toBe(1.25);
			expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).toBe('1.25');
		}
	});

	it('[RATETRUTH-U09] apply rejected by a swapped-in element reconciles control and storage to actual', () => {
		const storage = fakeStorage();
		let element: RateHolder = { playbackRate: 1 };
		const speed = createPlaybackSpeed({ storage, audio: () => element });
		expect(speed.set(1.5)).toBe(1.5);

		element = rejectingAudio(1);
		expect(speed.apply()).toBe(1);
		expect(speed.current()).toBe(1);
		expect(element.playbackRate).toBe(1);
		expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).toBe('1');
	});

	it('apply reads the rate from a replacement element when its setter throws', () => {
		const storage = fakeStorage();
		let element: RateHolder = { playbackRate: 1 };
		const speed = createPlaybackSpeed({ storage, audio: () => element });
		expect(speed.set(1.3)).toBe(1.3);

		element = throwingSetterAudio(1);
		expect(speed.apply()).toBe(1);
		expect(speed.current()).toBe(1);
		expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).toBe('1.3');
	});

	it('restores the saved speed on the next working element after a throwing setter', () => {
		const storage = fakeStorage({ [PLAYBACK_SPEED_STORAGE_KEY]: '1.3' });
		let element = throwingSetterAudio(1);
		const speed = createPlaybackSpeed({ storage, audio: () => element });
		expect(speed.apply()).toBe(1);
		expect(speed.set(2)).toBe(1);
		speed.observeNativeRate(element);

		element = { playbackRate: 1 };
		expect(speed.apply()).toBe(1.3);
		expect(element.playbackRate).toBe(1.3);
		expect(speed.current()).toBe(1.3);
		expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).toBe('1.3');
	});
});

describe('rate truth: storage and no-audio controls', () => {
	it('[RATETRUTH-U10] blocked storage stays usable in memory across sets', () => {
		const audio: RateHolder = { playbackRate: 1 };
		const speed = createPlaybackSpeed({ storage: throwingStorage(), audio: () => audio });
		expect(speed.current()).toBe(DEFAULT_PLAYBACK_SPEED);

		expect(() => speed.set(1.5)).not.toThrow();
		expect(speed.current()).toBe(1.5);
		expect(audio.playbackRate).toBe(1.5);
		expect(() => speed.set(1.25)).not.toThrow();
		expect(speed.current()).toBe(1.25);
		expect(audio.playbackRate).toBe(1.25);
	});

	it('[RATETRUTH-U12] set and apply without an audio element persist and never throw', () => {
		const storage = fakeStorage();
		const speed = createPlaybackSpeed({ storage, audio: () => null });

		expect(speed.set(1.5)).toBe(1.5);
		expect(speed.current()).toBe(1.5);
		expect(storage.getItem(PLAYBACK_SPEED_STORAGE_KEY)).toBe('1.5');
		expect(speed.apply()).toBe(1.5);
	});
});
