import { ApiError } from '#lib/api/errors.js';
import { buildShareQuery, parseTimestampParam } from '#lib/player/shareTimestamp.js';
import type { ShareKind } from '#lib/share/target.js';
import { realPage } from './meta.js';

type Reader = { get<T>(path: string, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> };

const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;

/** A song we don't have yet, with the release and position the catalogue lists it on. */
export type MissingSong = { release?: string; place?: { medium_no: number; track_no: number } };

function missingSong({ release_mbid: release, medium_no, track_no }: Record<string, unknown>): MissingSong {
	if (typeof release !== 'string' || !MBID.test(release)) return {};
	return { release: release.toLowerCase(), ...(typeof medium_no === 'number' && typeof track_no === 'number' && { place: { medium_no, track_no } }) };
}

/** Where a signed-in member goes: a page, a song we don't have yet, or null when the song is unknown. */
export async function forwardTarget(client: Reader, kind: ShareKind, id: string, t: string | null, signal: AbortSignal): Promise<string | MissingSong | null> {
	if (kind !== 'track') return realPage(kind, id);
	let row: unknown;
	try {
		row = await client.get<unknown>(`/v1/tracks/${id}`, undefined, signal);
	} catch (cause) {
		if (cause instanceof ApiError && cause.status === 404) return null;
		throw cause;
	}
	const body = typeof row === 'object' && row !== null ? (row as Record<string, unknown>) : {};
	if (body.available === false) return missingSong(body);
	const seconds = parseTimestampParam(t);
	if (seconds === null) return realPage(kind, id);
	if (typeof body.track_id !== 'string' || !MBID.test(body.track_id)) return realPage(kind, id);
	return `/library/tracks?${buildShareQuery(body.track_id.toLowerCase(), seconds)}`;
}
