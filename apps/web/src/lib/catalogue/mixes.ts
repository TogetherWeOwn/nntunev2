import { artAt } from '../library/art.js';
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

/** A saved mix is an ordinary account playlist named for its day (or week), so tomorrow's different "Daily Mix 1" saves as its own playlist and the same day's save is found again by name. */
export function mixPlaylistName(mix: Pick<Mix, 'title' | 'period'>): string {
	const day = /^(\d{4})-(\d{2})-(\d{2})$/.exec(mix.period);
	const week = /^\d{4}-W(\d{2})$/.exec(mix.period);
	const when = day
		? `${+day[3]!} ${['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'][+day[2]! - 1] ?? day[2]}`
		: week ? `week ${+week[1]!}` : mix.period;
	return `${mix.title} · ${when}`;
}
