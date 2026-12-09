import { parseTracks, type CatalogueTrack } from './client.js';

/** The member's Daylist for the current time of day; `tracks` is empty, with a `reason`, until there is enough listening. */
export type Daylist = {
	/** `YYYY-MM-DD-<part>` in the member's local time; the list is stable within a slot. */
	slot: string;
	part: string | null;
	title: string;
	subtitle: string;
	tracks: CatalogueTrack[];
	reason: string | null;
};

type Json = Record<string, unknown>;
const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value : null);

/** Like the catalogue parsers, a bad row is dropped; a body that is not an object cannot be shown, so that throws. */
export function parseDaylist(value: unknown): Daylist {
	if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new Error('Invalid daylist');
	const body = value as Json;
	return {
		slot: text(body.slot) ?? '', part: text(body.part), title: text(body.title) ?? 'Daylist', subtitle: text(body.subtitle) ?? '',
		tracks: parseTracks(body.tracks).filter((track) => track.available), reason: text(body.reason)
	};
}

type Reader = { get<T>(path: string, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> };

/** `utcOffsetMinutes` is minutes east of UTC, i.e. `-new Date().getTimezoneOffset()`. */
export async function readDaylist(client: Reader, utcOffsetMinutes: number, signal: AbortSignal): Promise<Daylist> {
	if (!Number.isInteger(utcOffsetMinutes) || Math.abs(utcOffsetMinutes) > 840) throw new TypeError('Invalid UTC offset');
	return parseDaylist(await client.get(`/v1/me/daylist?utc_offset=${utcOffsetMinutes}`, undefined, signal));
}
