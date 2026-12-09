import { ApiError } from '#lib/api/errors.js';
import { buildShareQuery, parseTimestampParam } from '#lib/player/shareTimestamp.js';
import type { ShareKind } from '#lib/share/target.js';

type Reader = { get<T>(path: string, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> };

const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;

export const realPage = (kind: ShareKind, id: string) => `/${kind}/${id}`;

/**
 * Where a signed-in member belongs. A song that is not playable returns null,
 * and the landing offers a request instead. `t` is the raw `?t=` value.
 */
export async function forwardTarget(client: Reader, kind: ShareKind, id: string, t: string | null, signal: AbortSignal): Promise<string | null> {
	if (kind !== 'track') return realPage(kind, id);
	let row: unknown;
	try {
		row = await client.get<unknown>(`/v1/tracks/${id}`, undefined, signal);
	} catch (cause) {
		if (cause instanceof ApiError && cause.status === 404) return null;
		throw cause;
	}
	const body = typeof row === 'object' && row !== null ? (row as Record<string, unknown>) : {};
	if (body.available === false) return null;
	const seconds = parseTimestampParam(t);
	if (seconds === null) return realPage(kind, id);
	if (typeof body.track_id !== 'string' || !MBID.test(body.track_id)) return realPage(kind, id);
	return `/library/tracks?${buildShareQuery(body.track_id.toLowerCase(), seconds)}`;
}
