import { writable } from 'svelte/store';
import { setting, type GetStorage } from '../settings/storage.js';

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
	normalise: boolean;
	crossfadeSeconds: number;
}

export const PLAYBACK_PREFS_STORAGE_KEY = 'nntune:playback-prefs:v1';
export const DEFAULT_PLAYBACK_PREFS: PlaybackPrefs = {
	eq: { enabled: false, preset: 'flat', gains: EQ_PRESETS.flat.gains },
	normalise: true,
	crossfadeSeconds: 0
};

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

function decodePrefs(value: unknown): PlaybackPrefs | undefined {
	if (!value || typeof value !== 'object' || Array.isArray(value)) return;
	const { eq, normalise, crossfadeSeconds } = value as Partial<PlaybackPrefs>;
	if (normalise !== undefined && typeof normalise !== 'boolean') return;
	if (crossfadeSeconds !== undefined && !Number.isFinite(crossfadeSeconds)) return;
	if (eq !== undefined && (!eq || typeof eq !== 'object' || Array.isArray(eq))) return;
	const { enabled, preset, gains } = eq ?? {};
	if (enabled !== undefined && typeof enabled !== 'boolean') return;
	if (preset !== undefined && (typeof preset !== 'string' || (preset !== 'custom' && !Object.hasOwn(EQ_PRESETS, preset)))) return;
	if (gains !== undefined && (!Array.isArray(gains) || gains.length !== EQ_BANDS_HZ.length || !gains.every(Number.isFinite))) return;
	const d = DEFAULT_PLAYBACK_PREFS;
	return {
		eq: {
			enabled: enabled ?? d.eq.enabled, preset: preset ?? d.eq.preset,
			gains: gains ? gains.map((g) => clamp(g, -EQ_MAX_DB, EQ_MAX_DB)) as unknown as EqGains : d.eq.gains
		},
		normalise: normalise ?? d.normalise,
		crossfadeSeconds: Math.round(clamp(crossfadeSeconds ?? d.crossfadeSeconds, 0, CROSSFADE_MAX_SECONDS))
	};
}

export function createPlaybackPrefs(getStorage?: GetStorage) {
	const saved = setting(PLAYBACK_PREFS_STORAGE_KEY, decodePrefs, JSON.stringify, getStorage);
	let current = DEFAULT_PLAYBACK_PREFS;
	const store = writable(current);
	function refresh() {
		const read = saved.read();
		if (read.kind === 'unreadable') return;
		current = read.kind === 'value' ? read.value : DEFAULT_PLAYBACK_PREFS;
		store.set(current);
	}
	function update(change: (prefs: PlaybackPrefs) => PlaybackPrefs) {
		current = saved.update(current, (base) => decodePrefs(change(base)) ?? base);
		store.set(current);
	}
	refresh();
	if (typeof window !== 'undefined') {
		window.addEventListener('storage', (event) => {
			if (event.key === PLAYBACK_PREFS_STORAGE_KEY) refresh();
		});
	}
	return {
		subscribe: store.subscribe,
		get: () => current,
		update,
		reset: () => {
			current = saved.replace(DEFAULT_PLAYBACK_PREFS);
			store.set(current);
		}
	};
}

export const playbackPrefs = createPlaybackPrefs();
