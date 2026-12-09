import { artAt } from '../library/art.js';
import type { SavedItem } from '../library/saved.svelte.js';
import type { Mix } from './mixes-client.js';

/** Up to this many cards sit on Home before "Show all". */
const HOME_LIMIT = 6;
/** The shelf shows this many Daily Mixes at most, so the other mixes are visible too. */
const HOME_DAILY = 3;

/** Daily Mixes first, then every other mix in the order the API sent them. */
export function mixGroups(mixes: readonly Mix[]) {
	return { daily: mixes.filter((mix) => mix.kind === 'daily'), more: mixes.filter((mix) => mix.kind !== 'daily') };
}

export function homeMixes(mixes: readonly Mix[]): Mix[] {
	const { daily, more } = mixGroups(mixes);
	return [...daily.slice(0, HOME_DAILY), ...more, ...daily.slice(HOME_DAILY)].slice(0, HOME_LIMIT);
}

/** The first four different covers: a 2x2 mosaic when there are four, a single cover when fewer. */
export const mixCovers = (mix: Mix, size: 250 | 500 = 250): string[] =>
	[...new Set(mix.tracks.flatMap((track) => (track.art_url ? [artAt(track.art_url, size)!] : [])))].slice(0, 4);

/** The same mix always gets the same tint, built only from the accent so it is never green. */
export function mixTint(id: string): { angle: number; strength: number } {
	let hash = 2166136261;
	for (const char of id) hash = Math.imul(hash ^ char.charCodeAt(0), 16777619) >>> 0;
	return { angle: (hash % 8) * 45, strength: 55 + ((hash >>> 8) % 4) * 10 };
}

export const mixHref = (mix: Pick<Mix, 'id'>) => `/made-for-you/${encodeURIComponent(mix.id)}`;

export const mixLine = (mix: Pick<Mix, 'subtitle'>) => (mix.subtitle ? [mix.subtitle] : []);

/** The account keeps a saved playlist under a UUID, so a mix and its day (or week) map to one fixed UUID: saving it again lands on the same row, and tomorrow's different "Daily Mix 1" is a new playlist. */
export function mixPlaylistId(mix: Pick<Mix, 'id' | 'period'>): string {
	const hex = [0, 1, 2, 3].map((seed) => {
		let hash = (0x811c9dc5 ^ (seed * 0x9e3779b1)) >>> 0;
		for (const char of `mix:${mix.id}:${mix.period}`) hash = Math.imul(hash ^ char.charCodeAt(0), 0x01000193) >>> 0;
		return hash.toString(16).padStart(8, '0');
	}).join('');
	return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/** Saving a mix keeps today's songs as a playlist; the id is the mix's and its period's, so saving again changes nothing. */
export const mixSavedItem = (mix: Mix): Omit<SavedItem, 'savedAt'> => ({
	kind: 'playlist', id: mixPlaylistId(mix), title: mix.title, subtitle: 'Made for you',
	artPath: mixCovers(mix)[0] ?? null, trackIds: mix.tracks.map((track) => track.mbid)
});
