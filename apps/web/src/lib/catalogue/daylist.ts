import { parseTracks, type CatalogueTrack } from './client.js';

export type Daylist = {
	slot: string;
	part: string | null;
	title: string;
	subtitle: string;
	tracks: CatalogueTrack[];
	reason: string | null;
};

type Json = Record<string, unknown>;
const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value : null);

export function parseDaylist(value: unknown): Daylist {
	if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new Error('Invalid daylist');
	const body = value as Json;
	return {
		slot: text(body.slot) ?? '', part: text(body.part), title: text(body.title) ?? 'Daylist', subtitle: text(body.subtitle) ?? '',
		tracks: parseTracks(body.tracks).filter((track) => track.available), reason: text(body.reason)
	};
}

type Reader = { get<T>(path: string, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> };

export async function readDaylist(client: Reader, utcOffsetMinutes: number, signal: AbortSignal): Promise<Daylist> {
	if (!Number.isInteger(utcOffsetMinutes) || Math.abs(utcOffsetMinutes) > 840) throw new TypeError('Invalid UTC offset');
	return parseDaylist(await client.get(`/v1/me/daylist?utc_offset=${utcOffsetMinutes}`, undefined, signal));
}
