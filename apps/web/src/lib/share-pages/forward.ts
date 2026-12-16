import { ApiError } from '#lib/api/errors.js';
import { buildShareQuery, parseTimestampParam } from '#lib/player/shareTimestamp.js';
import type { ShareKind } from '#lib/share/target.js';
import { realPage } from './meta.js';

type Reader = { get<T>(path: string, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> };

const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;

/** Where a signed-in member goes: a page, a song we don't have yet (with the release it was shared from), or null when unknown. */
export async function forwardTarget(client: Reader, kind: ShareKind, id: string, t: string | null, signal: AbortSignal): Promise<string | { release: string | null } | null> {
	if (kind !== 'track') return realPage(kind, id);
	let row: unknown;
	try {
		row = await client.get<unknown>(`/v1/tracks/${id}`, undefined, signal);
	} catch (cause) {
		if (cause instanceof ApiError && cause.status === 404) return null;
		throw cause;
	}
	const body = typeof row === 'object' && row !== null ? (row as Record<string, unknown>) : {};
	if (body.available === false) return { release: typeof body.release_mbid === 'string' && MBID.test(body.release_mbid) ? body.release_mbid.toLowerCase() : null };
	const seconds = parseTimestampParam(t);
	if (seconds === null) return realPage(kind, id);
	if (typeof body.track_id !== 'string' || !MBID.test(body.track_id)) return realPage(kind, id);
	return `/library/tracks?${buildShareQuery(body.track_id.toLowerCase(), seconds)}`;
}
