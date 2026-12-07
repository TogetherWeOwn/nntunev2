const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;

export function catalogueArt(kind: 'release' | 'release-group' | 'artist', id: unknown, value: unknown): string | null {
	if (typeof id !== 'string' || !MBID.test(id)) return null;
	const path = kind === 'artist' ? `/v1/artists/${id}/image` : `/v1/${kind === 'release' ? 'releases' : 'release-groups'}/${id}/art`;
	if (path === value) return path;
	// The CDN only serves release and artist art.
	if (kind === 'release-group' || typeof value !== 'string' || !URL.canParse(value)) return null;
	const url = new URL(value);
	const trusted = ['https://art.nntune.com', 'https://stream.nntune.com', 'https://stream-staging.nntune.com']
		.includes(url.origin);
	return trusted && !url.username && !url.password && !url.search && !url.hash &&
		url.pathname === `/v1/art/${kind}/${id.toLowerCase()}/500` ? path : null;
}

export function libraryArt(item: Record<string, unknown>, size: 250 | 500 | 1200): string | null {
	if (typeof item.art_url !== 'string' || item.art_url.startsWith('/')) return null;
	const path = catalogueArt('release', item.release_mbid, item.art_url);
	return path && `${path}?size=${size}`;
}
