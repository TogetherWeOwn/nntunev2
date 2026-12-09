import { error, type RequestEvent } from '@sveltejs/kit';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { SESSION_API } from '$app/env/private';
import { parseShareKind } from '#lib/share/target.js';
import { readShare, ShareUnavailableError, type Share, type ShareSource } from './read-share.js';

const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;
const PLAYLIST_ID = /^[\w-]{22}$/;

function source(origin: string): ShareSource {
	const api = SESSION_API;
	if (api) return { fetch: (input, init) => api.fetch(input, init), base: origin };
	return { fetch: (input, init) => fetch(input, init), base: PUBLIC_API_BASE_URL || origin };
}

/** Shared by the landing and the embed: a malformed or unknown share is a 404, an API failure a referenced 502. */
export async function loadShare({ params, url, locals }: Pick<RequestEvent, 'params' | 'url' | 'locals'>) {
	const kind = parseShareKind(params.kind ?? '');
	const id = params.id ?? '';
	if (!kind || !(kind === 'playlist' ? PLAYLIST_ID : MBID).test(id)) error(404, 'Not found');
	if (kind === 'playlist') return { kind, id, origin: url.origin, share: null as Share | null };
	try {
		const share = await readShare(kind, id, source(url.origin));
		if (!share) error(404, 'Not found');
		return { kind, id: share.mbid, origin: url.origin, share };
	} catch (cause) {
		if (!(cause instanceof ShareUnavailableError)) throw cause;
		error(502, { message: 'This preview is unavailable right now.', request_id: locals.traceId?.slice(0, 16) });
	}
}
