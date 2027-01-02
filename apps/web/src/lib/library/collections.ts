import { artColor, catalogueArt } from './art.js';
import { canonicalMetadata, findNeedle } from './canonical-compare.js';

export type CollectionFilter = 'all' | 'albums' | 'artists';
export type CollectionSort = 'catalogue' | 'title' | 'creator';
export type Collection = {
	id: string;
	kind: 'Album' | 'Artist';
	title: string;
	creator: string;
	artPath: string | null;
	color?: string;
	releaseGroupMbid?: string;
};

// Album detail accepts a release ID when the shelf does not have the group ID.
export const albumHref = (row: Collection) => `/album/${row.releaseGroupMbid ?? row.id}`;

export const COLLECTION_LIMIT = 50;
const MBID = /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i;

function parseCollections(value: unknown, kind: Collection['kind']): Collection[] {
	if (!Array.isArray(value) || value.length > COLLECTION_LIMIT) throw new Error('Invalid catalogue page');
	const seen = new Set<string>();
	return value.flatMap((entry: unknown) => {
		if (typeof entry !== 'object' || entry === null) throw new Error('Invalid catalogue row');
		const { mbid, title, name, artist, art_url, image_url, cover_dominant_color, release_type, release_group_mbid } = entry as Record<string, unknown>;
		const label = kind === 'Album' ? title : name;
		if (typeof mbid !== 'string' || !MBID.test(mbid) || typeof label !== 'string') throw new Error('Invalid catalogue row');
		const id = mbid.toLowerCase();
		if (seen.has(id)) throw new Error('Duplicate catalogue row');
		seen.add(id);
		if (kind === 'Album' && release_type !== 'Album') return [];
		return {
			id,
			kind,
			title: label.trim() ? label : (kind === 'Album' ? 'Untitled album' : 'Unknown artist'),
			creator: kind === 'Album' && typeof artist === 'string' ? artist : '',
			artPath: catalogueArt(kind === 'Album' ? 'release' : 'artist', mbid, kind === 'Album' ? art_url : image_url),
			...(kind === 'Album' && artColor(cover_dominant_color) ? { color: artColor(cover_dominant_color)! } : {}),
			...(kind === 'Album' && typeof release_group_mbid === 'string' && MBID.test(release_group_mbid)
				? { releaseGroupMbid: release_group_mbid.toLowerCase() } : {})
		};
	});
}

export async function loadCollections(
	client: { get(path: string, query?: undefined, signal?: AbortSignal): Promise<unknown> },
	filter: CollectionFilter,
	signal?: AbortSignal
): Promise<Collection[]> {
	const read = (path: string) => (signal ? client.get(path, undefined, signal) : client.get(path));
	const [albums, artists] = await Promise.all([
		filter === 'artists' ? [] : read('/v1/releases').then((rows) => parseCollections(rows, 'Album')),
		filter === 'albums' ? [] : read('/v1/artists').then((rows) => parseCollections(rows, 'Artist'))
	]);
	return [...albums, ...artists];
}

export function displayCollections(rows: readonly Collection[], query: string, sort: CollectionSort, reverse: boolean): Collection[] {
	const { canonical } = findNeedle(query);
	const visible = rows.filter(({ title, creator }) => [title, creator].some((text) => canonicalMetadata(text).includes(canonical)));
	if (sort !== 'catalogue') {
		const key = (row: Collection) => sort === 'creator' ? row.creator || row.title : row.title;
		visible.sort((a, b) => key(a).localeCompare(key(b)) || a.title.localeCompare(b.title) || a.id.localeCompare(b.id));
	}
	return reverse ? visible.reverse() : visible;
}
