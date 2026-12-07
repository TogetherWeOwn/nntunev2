import { describe, expect, it } from 'vitest';
import { createPlaybackSpeed, PLAYBACK_SPEED_STORAGE_KEY } from './playbackSpeed.js';

/**
 * Test-Author owned RED acceptance for persisted playback speed. The Builder
 * implements `playbackSpeed.ts` to satisfy this file and must not edit it.
 *
 * LOCKED CONTRACT (`apps/web/src/lib/player/playbackSpeed.ts`):
 * - `MIN_PLAYBACK_SPEED = 0.5`, `MAX_PLAYBACK_SPEED = 2`,
 *   `DEFAULT_PLAYBACK_SPEED = 1`,
 *   `PLAYBACK_SPEED_STORAGE_KEY = 'nntune:playback-speed:v1'`.
 * - `clampPlaybackSpeed(rate)`: finite rates clamp into [0.5, 2];
 *   non-finite rates (NaN, +/-Infinity) become 1.
 * - `parsePlaybackSpeed(raw: string | null)`: parses a stored value;
 *   null/blank/unparseable input becomes 1 (blank is garbage, not 0:
 *   `Number('')` is 0, so trim-and-reject blanks before parsing);
 *   out-of-range numerics fall back through the clamp ('3' becomes 2).
 * - `createPlaybackSpeed({ storage, audio, storageKey? })` where `storage`
 *   is `Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>` and `audio` is
 *   `() => { playbackRate: number } | null | undefined`. Reads the persisted
 *   rate once at construction (fail-soft: storage errors become the default,
 *   never throw). `storageKey` defaults to `PLAYBACK_SPEED_STORAGE_KEY`.
 * - `speed.current()`: the effective rate (persisted-or-default, then sets).
 * - `speed.set(rate)`: clamps, applies to the current audio element when one
 *   exists, persists `String(effective)` (fail-soft: a throwing store still
 *   applies to audio, never throws), returns the effective rate.
 * - `speed.apply()`: re-applies `current()` to the current audio element
 *   (for element swaps), returns the effective rate.
 */

type FakeAudio = { playbackRate: number };

function fakeStorage(initial: Record<string, string> = {}) {
	const map = new Map(Object.entries(initial));
	return {
		getItem: (key: string) => map.get(key) ?? null,
		setItem: (key: string, value: string) => void map.set(key, value),
		removeItem: (key: string) => void map.delete(key),
		raw: map
	};
}

describe('playback speed persistence round-trip', () => {
	it('an invalid persisted value falls back to the default', () => {
		const storage = fakeStorage({ [PLAYBACK_SPEED_STORAGE_KEY]: 'ludicrous' });
		const audio: FakeAudio = { playbackRate: 1 };

		expect(createPlaybackSpeed({ storage, audio: () => audio }).current()).toBe(1);
	});
});

describe('playback speed failure containment', () => {
	it('apply pushes the current rate onto a swapped-in element', () => {
		const storage = fakeStorage();
		let element: FakeAudio | null = { playbackRate: 1 };
		const speed = createPlaybackSpeed({ storage, audio: () => element });
		speed.set(1.5);

		element = { playbackRate: 1 };
		expect(speed.apply()).toBe(1.5);
		expect(element.playbackRate).toBe(1.5);
	});
});
