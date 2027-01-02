import type { ListenerOwner, Owned } from '../listener/ownership.js';
import { parseTracks, type CatalogueTrack } from './client.js';

export type Daylist<T extends CatalogueTrack = CatalogueTrack> = {
	slot: string;
	part: string | null;
	title: string;
	subtitle: string;
	tracks: T[];
	reason: string | null;
};
export type OwnedDaylist = Daylist<Owned<CatalogueTrack>>;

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

export async function readDaylist(owner: ListenerOwner, utcOffsetMinutes: number, signal: AbortSignal): Promise<OwnedDaylist> {
	if (!Number.isInteger(utcOffsetMinutes) || Math.abs(utcOffsetMinutes) > 840) throw new TypeError('Invalid UTC offset');
	const parsed = parseDaylist(await owner.api.get(`/v1/me/daylist?utc_offset=${utcOffsetMinutes}`, undefined, signal));
	return { ...parsed, tracks: owner.ownAll(parsed.tracks) };
}
