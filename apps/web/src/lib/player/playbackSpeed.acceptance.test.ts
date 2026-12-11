import { describe, expect, it } from 'vitest';
import { createPlaybackSpeed, PLAYBACK_SPEED_STORAGE_KEY } from './playbackSpeed.js';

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
