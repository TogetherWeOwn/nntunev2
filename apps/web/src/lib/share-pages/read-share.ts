export type SharedKind = 'track' | 'album' | 'artist';

export type Share = {
	kind: SharedKind;
	mbid: string;
	title: string;
	artist: string | null;
	album: string | null;
	year: number | null;
	art_url: string;
};

export type ShareSource = { fetch: (input: URL, init?: RequestInit) => Promise<Response>; base: string };

export class ShareUnavailableError extends Error {}

const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/;
const ART = /^\/v1\/art\/(?:placeholder|[a-z-]+\/[a-f0-9-]{36}\/\d+)$/;
const TIMEOUT_MS = 5_000;

const text = (value: unknown) => (typeof value === 'string' && value.trim() !== '' ? value : null);
const optionalText = (value: unknown) => (value === null ? null : text(value));
const year = (value: unknown) => (value === null ? null : Number.isSafeInteger(value) ? (value as number) : undefined);

function parse(kind: SharedKind, mbid: string, body: unknown): Share {
	const row = typeof body === 'object' && body !== null && !Array.isArray(body) ? (body as Record<string, unknown>) : {};
	const title = text(row.title);
	const artist = optionalText(row.artist);
	const album = optionalText(row.album);
	const first = year(row.year);
	const art = row.art_url;
	if (row.kind !== kind || row.mbid !== mbid || !title || artist === undefined || album === undefined ||
		first === undefined || typeof art !== 'string' || !ART.test(art)) {
		throw new ShareUnavailableError('The share response is malformed');
	}
	return { kind, mbid, title, artist, album, year: first, art_url: art };
}

/** The public, session-free preview of a song, album or artist; null when the catalogue does not know it. */
export async function readShare(kind: SharedKind, mbid: string, { fetch, base }: ShareSource): Promise<Share | null> {
	const id = mbid.toLowerCase();
	if (!MBID.test(id)) return null;
	let response: Response;
	try {
		response = await fetch(new URL(`/v1/share/${kind}/${id}`, base), {
			headers: { accept: 'application/json' },
			redirect: 'manual',
			signal: AbortSignal.timeout(TIMEOUT_MS)
		});
	} catch {
		throw new ShareUnavailableError('The share request failed');
	}
	if (response.status === 404) {
		await response.body?.cancel().catch(() => {});
		return null;
	}
	if (response.status !== 200) {
		await response.body?.cancel().catch(() => {});
		throw new ShareUnavailableError(`The share request returned ${response.status}`);
	}
	return parse(kind, id, await response.json().catch(() => null));
}
