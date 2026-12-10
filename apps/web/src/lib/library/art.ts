const MBID = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;
const COLOR = /^#[0-9a-f]{6}$/;

export const ART_SIZES = [250, 500, 1200] as const;
export type ArtSize = (typeof ART_SIZES)[number];
export type ArtKind = 'release' | 'release-group' | 'artist';

/** The public same-origin route the edge caches: it needs no session, so a page of covers costs no database work. */
export function artUrl(kind: ArtKind, id: unknown, size: ArtSize = 500): string | null {
	return typeof id === 'string' && MBID.test(id) ? `/v1/art/${kind}/${id.toLowerCase()}/${size}` : null;
}

/** The same cover at another rendition. */
export const artAt = (path: string | null, size: ArtSize) => path && path.replace(/\/\d+$/, `/${size}`);

/** All renditions of a public art path, for the browser to choose from given `sizes`; undefined for any other source. */
export const artSrcset = (src: string) => /^\/v1\/art\/[a-z-]+\/[a-f0-9-]{36}\/\d+$/.test(src)
	? ART_SIZES.map((size) => `${artAt(src, size)} ${size}w`).join(', ') : undefined;

/**
 * Whether the API says this cover exists: an absolute public art URL from a trusted origin, or the
 * own-origin private path that search, release-group and artist detail rows still carry. Either way
 * the result is the public path built from the id, never the value itself.
 */
export function catalogueArt(kind: ArtKind, id: unknown, value: unknown): string | null {
	const path = artUrl(kind, id);
	if (!path || typeof value !== 'string') return null;
	const lowered = String(id).toLowerCase();
	if (value.toLowerCase() === (kind === 'artist' ? `/v1/artists/${lowered}/image` : `/v1/${kind === 'release' ? 'releases' : 'release-groups'}/${lowered}/art`)) return path;
	if (!URL.canParse(value)) return null;
	const url = new URL(value);
	const trusted = ['https://art.nntune.com', 'https://stream.nntune.com', 'https://stream-staging.nntune.com']
		.includes(url.origin);
	return trusted && !url.username && !url.password && !url.search && !url.hash && url.pathname === path ? path : null;
}

const RELEASE_ART = /^\/v1\/releases\/([a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12})\/art$/i;

/**
 * An album row's cover: its release group's, or the edition the API chose to show, which a list row names only in
 * the art path itself because its `release_mbid` is some other release of the group.
 */
export function albumArt(group: unknown, release: unknown, value: unknown): string | null {
	const shown = typeof value === 'string' ? RELEASE_ART.exec(value)?.[1] : undefined;
	return catalogueArt('release-group', group, value) ?? catalogueArt('release', shown ?? release, value);
}

export function libraryArt(item: Record<string, unknown>, size: ArtSize): string | null {
	return artAt(catalogueArt('release', item.release_mbid, item.art_url), size);
}

/** `cover_dominant_color` as `#rrggbb`, or null. */
export const artColor = (value: unknown) => (typeof value === 'string' && COLOR.test(value) ? value : null);
