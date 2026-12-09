import { writable } from 'svelte/store';
import { browserStorage } from '../library/cache.js';

/** Device-local sound shaping. Speed and volume keep their own stores. */
export const EQ_BANDS_HZ = [60, 150, 400, 1000, 2400, 15000] as const;
export type EqGains = readonly [number, number, number, number, number, number];
export const EQ_MAX_DB = 12;
export const CROSSFADE_MAX_SECONDS = 12;

export const EQ_PRESETS = {
	flat: { label: 'Flat', gains: [0, 0, 0, 0, 0, 0] },
	'bass-booster': { label: 'Bass booster', gains: [6, 4, 1, 0, 0, 0] },
	'bass-reducer': { label: 'Bass reducer', gains: [-6, -4, -1, 0, 0, 0] },
	'treble-booster': { label: 'Treble booster', gains: [0, 0, 0, 1, 4, 6] },
	'treble-reducer': { label: 'Treble reducer', gains: [0, 0, 0, -1, -4, -6] },
	'vocal-booster': { label: 'Vocal booster', gains: [-2, -1, 1, 4, 3, 0] },
	'spoken-word': { label: 'Spoken word', gains: [-3, -1, 2, 4, 3, -1] },
	acoustic: { label: 'Acoustic', gains: [4, 3, 1, 1, 3, 3] },
	classical: { label: 'Classical', gains: [3, 2, -1, -1, 1, 3] },
	dance: { label: 'Dance', gains: [6, 4, 1, 0, 3, 4] },
	electronic: { label: 'Electronic', gains: [5, 3, 0, -2, 3, 5] },
	'hip-hop': { label: 'Hip-hop', gains: [5, 4, 1, 2, -1, 2] },
	jazz: { label: 'Jazz', gains: [3, 2, -2, 2, 3, 4] },
	pop: { label: 'Pop', gains: [-1, 2, 4, 3, 1, -1] },
	rock: { label: 'Rock', gains: [5, 3, -1, 0, 3, 5] },
	loudness: { label: 'Loudness', gains: [6, 3, 0, 0, 2, 5] },
	'small-speakers': { label: 'Small speakers', gains: [4, 3, 2, 0, -1, -2] }
} as const satisfies Record<string, { label: string; gains: EqGains }>;
export type EqPresetId = keyof typeof EQ_PRESETS;

export interface PlaybackPrefs {
	eq: { enabled: boolean; preset: EqPresetId | 'custom'; gains: EqGains };
	/** Level loud and quiet tracks toward one volume. */
	normalise: boolean;
	/** 0 = off. Gapless needs no setting: it happens whenever the next track can be prepared. */
	crossfadeSeconds: number;
}

export const PLAYBACK_PREFS_STORAGE_KEY = 'nntune:playback-prefs:v1';
export const DEFAULT_PLAYBACK_PREFS: PlaybackPrefs = {
	eq: { enabled: false, preset: 'flat', gains: EQ_PRESETS.flat.gains },
	normalise: true,
	crossfadeSeconds: 0
};

const clamp = (value: unknown, min: number, max: number, fallback: number) =>
	typeof value === 'number' && Number.isFinite(value) ? Math.min(max, Math.max(min, value)) : fallback;

/** Anything missing or malformed falls back field by field, so a stale record never blocks playback. */
export function parsePlaybackPrefs(raw: string | null): PlaybackPrefs {
	let value: Record<string, any> = {};
	try { value = JSON.parse(raw ?? 'null') ?? {}; } catch { /* use defaults */ }
	const d = DEFAULT_PLAYBACK_PREFS;
	const gains = Array.isArray(value.eq?.gains) && value.eq.gains.length === EQ_BANDS_HZ.length
		? (value.eq.gains.map((g: unknown) => clamp(g, -EQ_MAX_DB, EQ_MAX_DB, 0)) as unknown as EqGains) : d.eq.gains;
	const preset = value.eq?.preset === 'custom' || value.eq?.preset in EQ_PRESETS ? value.eq.preset : d.eq.preset;
	return {
		eq: { enabled: value.eq?.enabled === true, preset, gains },
		normalise: typeof value.normalise === 'boolean' ? value.normalise : d.normalise,
		crossfadeSeconds: Math.round(clamp(value.crossfadeSeconds, 0, CROSSFADE_MAX_SECONDS, d.crossfadeSeconds))
	};
}

type Storage = Pick<globalThis.Storage, 'getItem' | 'setItem'> | null;

/** Live preferences for this browser. Other tabs' edits arrive through the `storage` event. */
export function createPlaybackPrefs(getStorage: () => Storage = () => browserStorage('local')) {
	const read = () => { try { return parsePlaybackPrefs(getStorage()?.getItem(PLAYBACK_PREFS_STORAGE_KEY) ?? null); } catch { return parsePlaybackPrefs(null); } };
	const store = writable<PlaybackPrefs>(read());
	let current = read();
	store.set(current);
	const commit = (next: PlaybackPrefs) => {
		current = next;
		store.set(next);
		try { getStorage()?.setItem(PLAYBACK_PREFS_STORAGE_KEY, JSON.stringify(next)); } catch { /* private mode: the choice still holds for this session */ }
	};
	if (typeof window !== 'undefined') {
		window.addEventListener('storage', (event) => {
			if (event.key === PLAYBACK_PREFS_STORAGE_KEY) { current = read(); store.set(current); }
		});
	}
	return {
		subscribe: store.subscribe,
		get: () => current,
		update: (change: (prefs: PlaybackPrefs) => PlaybackPrefs) => commit(parsePlaybackPrefs(JSON.stringify(change(current)))),
		reset: () => commit(DEFAULT_PLAYBACK_PREFS)
	};
}

/** The one instance the player and Settings share. */
export const playbackPrefs = createPlaybackPrefs();
