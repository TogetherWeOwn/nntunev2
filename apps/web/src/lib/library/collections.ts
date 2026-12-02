import { catalogueArt } from './art.js';
import { canonicalMetadata, findNeedle } from './canonical-compare.js';

export type CollectionFilter = 'all' | 'albums' | 'artists';
export type CollectionSort = 'catalogue' | 'title' | 'creator';
export type Collection = {
	id: string;
	kind: 'Album' | 'Artist';
	title: string;
	creator: string;
	artPath: string | null;
	artAvailable?: true;
};

// The member catalogue returns at most 50 rows per endpoint, with no cursor.
export const COLLECTION_LIMIT = 50;
const MBID = /^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/i;

function parseCollections(value: unknown, kind: Collection['kind']): Collection[] {
	if (!Array.isArray(value) || value.length > COLLECTION_LIMIT) throw new Error('Invalid catalogue page');
	const seen = new Set<string>();
	return value.flatMap((entry: unknown) => {
		if (typeof entry !== 'object' || entry === null) throw new Error('Invalid catalogue row');
		const { mbid, title, name, artist, art_url, image_url, release_type } = entry as Record<string, unknown>;
		const label = kind === 'Album' ? title : name;
		if (typeof mbid !== 'string' || !MBID.test(mbid) || typeof label !== 'string') throw new Error('Invalid catalogue row');
		const id = mbid.toLowerCase();
		if (seen.has(id)) throw new Error('Duplicate catalogue row');
		seen.add(id);
		if (kind === 'Album' && release_type !== 'Album') return [];
		const source = kind === 'Album' ? art_url : image_url;
		const artPath = catalogueArt(kind === 'Album' ? 'release' : 'artist', mbid, source);
		const enable = artPath && typeof source === 'string' && !source.startsWith('/');
		return {
			id,
			kind,
			title: label.trim() ? label : (kind === 'Album' ? 'Untitled album' : 'Unknown artist'),
			creator: kind === 'Album' && typeof artist === 'string' ? artist : '',
			artPath,
			...(enable ? { artAvailable: true as const } : {})
		};
	});
}

export async function loadCollections(client: { get(path: string): Promise<unknown> }, filter: CollectionFilter): Promise<Collection[]> {
	const [albums, artists] = await Promise.all([
		filter === 'artists' ? [] : client.get('/v1/releases').then((rows) => parseCollections(rows, 'Album')),
		filter === 'albums' ? [] : client.get('/v1/artists').then((rows) => parseCollections(rows, 'Artist'))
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
