import { afterEach, expect, it, vi } from 'vitest';
import type { PlaybackPrefs } from './playbackPrefs.js';

const saved: PlaybackPrefs = {
	eq: { enabled: true, preset: 'custom', gains: [2, 0, 0, 0, 0, 0] },
	normalise: false,
	crossfadeSeconds: 0
};

afterEach(() => {
	vi.unstubAllGlobals();
});

async function loadPlayerPrefs() {
	vi.resetModules();
	return (await import('./playbackPrefs.js')).playbackPrefs;
}

async function changeCrossfade(storageAtStartup: 'available' | 'blocked') {
	const entries = new Map<string, string>();
	const storage = {
		getItem: (key: string) => entries.get(key) ?? null,
		setItem: (key: string, value: string) => { entries.set(key, value); }
	};
	let blocked = false;
	vi.stubGlobal('window', {
		addEventListener: vi.fn(),
		get localStorage() {
			if (blocked) throw new DOMException('Storage blocked', 'SecurityError');
			return storage;
		}
	});

	const previous = await loadPlayerPrefs();
	previous.update(() => saved);

	blocked = storageAtStartup === 'blocked';
	const prefs = await loadPlayerPrefs();
	blocked = false;
	prefs.update((current) => ({ ...current, crossfadeSeconds: 4 }));

	return (await loadPlayerPrefs()).get();
}

it('turning on crossfade preserves custom EQ and leaves normalization off after reload', async () => {
	expect(await changeCrossfade('available')).toEqual({ ...saved, crossfadeSeconds: 4 });
});

it('changing crossfade after storage access returns preserves custom EQ and leaves normalization off', async () => {
	expect(await changeCrossfade('blocked')).toEqual({ ...saved, crossfadeSeconds: 4 });
});

it('keeps known settings through a denied storage event and refuses writes until it can merge', async () => {
	const window = new EventTarget();
	vi.stubGlobal('window', window);
	let raw = JSON.stringify(saved);
	let blocked = false;
	const storage = {
		getItem() {
			if (blocked) throw new Error('denied');
			return raw;
		},
		setItem: vi.fn((_: string, value: string) => { raw = value; })
	};
	const { createPlaybackPrefs, DEFAULT_PLAYBACK_PREFS, PLAYBACK_PREFS_STORAGE_KEY } = await import('./playbackPrefs.js');
	const prefs = createPlaybackPrefs(() => storage);
	const refresh = () => window.dispatchEvent(Object.assign(new Event('storage'), { key: PLAYBACK_PREFS_STORAGE_KEY }));
	blocked = true;
	refresh();
	expect(prefs.get()).toEqual(saved);
	prefs.update((current) => ({ ...current, crossfadeSeconds: 3 }));
	expect(prefs.get()).toEqual({ ...saved, crossfadeSeconds: 3 });
	blocked = false;
	raw = '{';
	refresh();
	expect(prefs.get()).toEqual({ ...saved, crossfadeSeconds: 3 });
	prefs.update((current) => ({ ...current, crossfadeSeconds: 4 }));
	expect(storage.setItem).not.toHaveBeenCalled();
	prefs.reset();
	expect(JSON.parse(raw)).toEqual(prefs.get());
	expect(createPlaybackPrefs(() => storage).get()).toEqual(DEFAULT_PLAYBACK_PREFS);

	raw = JSON.stringify(saved);
	prefs.update((current) => ({ ...current, crossfadeSeconds: 5 }));
	expect(JSON.parse(raw)).toEqual({ ...saved, crossfadeSeconds: 5 });
});
