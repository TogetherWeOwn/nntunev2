import { describe, expect, it, vi } from 'vitest';
import { artSrcset, libraryArt } from './art.js';
import { albumHref, COLLECTION_LIMIT, displayCollections, loadCollections } from './collections.js';

const id = 'abcdef00-0000-4000-8000-000000000001';
const path = `/v1/art/release/${id}/500`;
const privatePath = `/v1/releases/${id}/art`;
const release = { mbid: id, title: 'Café Radio', artist: 'North', art_url: privatePath, release_type: 'Album' };
const single = { ...release, mbid: id.replace(/1$/, '3'), title: '', release_type: 'Single' };
const unnamed = id.replace(/1$/, '4');

function clientFor(albums: unknown, artists: unknown = []) {
	return { get: vi.fn(async (url: string) => url === '/v1/releases' ? albums : artists) };
}

describe('member collections', () => {
	it('loads selected types and keeps browsing when catalogue names are blank', async () => {
		const client = clientFor([release, single], [{ mbid: id, name: 'North', art_url: path }, { mbid: unnamed, name: ' ' }]);
		expect(await loadCollections(client, 'artists')).toEqual([
			{ id, kind: 'Artist', title: 'North', creator: '', artPath: null },
			{ id: unnamed, kind: 'Artist', title: 'Unknown artist', creator: '', artPath: null }
		]);
		expect(client.get.mock.calls).toEqual([['/v1/artists']]);
		expect((await loadCollections(client, 'all')).map((row) => row.kind)).toEqual(['Album', 'Artist', 'Artist']);
	});

	it('keeps a valid release_group_mbid and ignores anything else', async () => {
		const group = 'ABCDEF00-0000-4000-8000-0000000000AA';
		const rows = (value: unknown) => loadCollections(clientFor([{ ...release, release_group_mbid: value }]), 'albums');
		expect((await rows(group))[0].releaseGroupMbid).toBe(group.toLowerCase());
		expect((await rows('not-an-mbid'))[0]).not.toHaveProperty('releaseGroupMbid');
	});

	it('accepts only the exact matching release art path', async () => {
		for (const art_url of [`https://art.invalid${path}`, `${privatePath}?variant=2`, privatePath.replace('0001/art', '0002/art')]) {
			expect((await loadCollections(clientFor([{ ...release, art_url }]), 'albums'))[0].artPath).toBeNull();
		}
		expect((await loadCollections(clientFor([release]), 'albums'))[0].artPath).toBe(path);
	});

	it('rejects oversized, malformed and duplicate pages', async () => {
		const albums = (payload: unknown) => loadCollections(clientFor(payload), 'albums');
		await expect(albums({ items: [] })).rejects.toThrow('Invalid catalogue page');
		await expect(albums([null])).rejects.toThrow('Invalid catalogue row');
		await expect(albums([release, { ...release, mbid: id.toUpperCase() }])).rejects.toThrow('Duplicate catalogue row');

		const page = Array.from({ length: COLLECTION_LIMIT + 1 }, (_, index) => ({
			...release,
			mbid: `abcdef00-0000-4000-8000-${String(index + 1).padStart(12, '0')}`
		}));
		await expect(albums(page.slice(0, COLLECTION_LIMIT))).resolves.toHaveLength(COLLECTION_LIMIT);
		await expect(albums(page)).rejects.toThrow('Invalid catalogue page');
	});

	it('sorts and filters loaded rows without changing catalogue order', async () => {
		const rows = await loadCollections(clientFor([release, { ...release, mbid: id.replace(/1$/, '2'), title: 'Aria', artist: 'South' }]), 'albums');
		expect(displayCollections(rows, '', 'title', false).map((row) => row.title)).toEqual(['Aria', 'Café Radio']);
		expect(displayCollections(rows, ' NORTH ', 'creator', true)).toEqual([rows[0]]);
		for (const query of ['Café', 'Café']) expect(displayCollections(rows, query, 'catalogue', false)).toEqual([rows[0]]);
		expect(displayCollections(rows, 'Cafe', 'catalogue', false)).toEqual([]);
		expect(displayCollections(rows, '', 'catalogue', true)).toEqual([rows[1], rows[0]]);
		expect(rows[0].title).toBe('Café Radio');
	});
});

it('keeps only a well-formed cover colour', async () => {
	const colors = await Promise.all(['#2080c0', 'red', '#2080C0', null].map(async (cover_dominant_color) =>
		(await loadCollections(clientFor([{ ...release, cover_dominant_color }]), 'albums'))[0].color));
	expect(colors).toEqual(['#2080c0', undefined, undefined, undefined]);
});

it('accepts enabled member artwork only at the matching catalogue path', async () => {
	const artistPath = `/v1/art/artist/${id}/500`;
	const cover = `https://art.nntune.com/v1/art/release/${id}/500`;
	const rows = await loadCollections(clientFor(
		[{ ...release, art_url: cover }],
		[{ mbid: id, name: 'North', image_url: `https://art.nntune.com/v1/art/artist/${id}/500` }]
	), 'all');
	expect(rows.map(({ artPath }) => artPath)).toEqual([path, artistPath]);
	expect(libraryArt({ release_mbid: id, art_url: cover }, 250)).toBe(path.replace('/500', '/250'));
	expect(libraryArt({ release_mbid: id, art_url: cover }, 500)).toBe(path);
	expect(artSrcset(path)).toBe(`${path.replace('/500', '/250')} 250w, ${path} 500w, ${path.replace('/500', '/1200')} 1200w`);
	expect(artSrcset('/placeholder-artwork.svg')).toBeUndefined();
	for (const host of ['stream.nntune.com', 'stream-staging.nntune.com']) {
		const art_url = cover.replace('art.nntune.com', host);
		expect(libraryArt({ release_mbid: id, art_url }, 250)).toBe(path.replace('/500', '/250'));
	}
	for (const art_url of [`${cover}?size=250`, `${cover}#art`, cover.replace('art.nntune.com', 'art.example.test'),
		cover.replace('art.nntune.com', 'art-staging.nntune.com'), cover.replace('art.nntune.com', 'staging.nntune.com'),
		cover.replace('https://', 'https://member@'), cover.replace('0001/500', '0002/500')]) {
		expect(libraryArt({ release_mbid: id, art_url }, 250)).toBeNull();
	}
});

it('keeps same-title albums distinct and prefers a release group when present', async () => {
	const north = '70000000-0000-4000-8000-000000000001';
	const south = '70000000-0000-4000-8000-000000000002';
	const northGroup = '70000000-0000-4000-8000-000000000003';
	const albums = await loadCollections({ get: async () => [
		{ mbid: north, release_group_mbid: northGroup, title: 'Echoes', artist: 'North', release_type: 'Album' },
		{ mbid: south, title: 'Echoes', artist: 'South', release_type: 'Album' }
	] }, 'albums');

	expect(albums.map(albumHref)).toEqual([`/album/${northGroup}`, `/album/${south}`]);
});
