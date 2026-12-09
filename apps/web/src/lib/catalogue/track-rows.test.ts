import { describe, expect, it } from 'vitest';
import type { CatalogueTrack } from './client.js';
import { playId } from './play.js';
import { catalogueTrackRow, libraryItemRow, libraryItemTrack, unknownPlayRow } from './track-rows.js';

const artist = '10000000-0000-4000-8000-000000000001';
const release = '30000000-0000-4000-8000-000000000001';
const track: CatalogueTrack = {
	mbid: '40000000-0000-4000-8000-000000000001', title: 'Coral', artist: 'Mira', artist_mbid: artist, release_mbid: release,
	release: 'Reef', year: 2024, duration_ms: 181_000, medium_no: 1, track_no: 1, art_url: null, available: false
};
const play = { key: 'Job_A:Play_A', trackId: 'Job_A', playedAt: new Date(1_700_000_000_000) };

describe('catalogueTrackRow', () => {
	it('links the artist, keeps availability and plays by the id the player queues', () => {
		const row = catalogueTrackRow({ ...track, track_id: '50000000-0000-4000-8000-000000000001' });
		expect(row).toMatchObject({ id: '50000000-0000-4000-8000-000000000001', artistHref: `/artist/${artist}`, album: 'Reef', playable: false });
		expect(row).not.toHaveProperty('albumHref');
		expect(catalogueTrackRow({ ...track, artist_mbid: null })).not.toHaveProperty('artistHref');
	});
});

describe('library rows', () => {
	const item = { id: 'rec-1', title: 'Coral', artist: 'Mira', release: 'Reef', release_mbid: release, duration_ms: 90_000 };

	it('a library item is playable, and a play gives it its own key and date', () => {
		expect(libraryItemRow(item)).toMatchObject({ key: 'rec-1', id: 'rec-1', title: 'Coral', album: 'Reef', durationMs: 90_000, playable: true });
		expect(libraryItemRow(item)).not.toHaveProperty('addedAt');
		expect(libraryItemRow(item, play)).toMatchObject({ key: 'Job_A:Play_A', id: 'rec-1', addedAt: 1_700_000_000 });
	});

	it('queues under the row id', () => {
		expect(playId(libraryItemTrack(item))).toBe(libraryItemRow(item).id);
		expect(libraryItemTrack({ id: 'bare' })).toMatchObject({ title: 'bare', artist: null, duration_ms: null, available: true });
	});

	it('a play missing from the library is an unplayable unknown track', () => {
		expect(unknownPlayRow(play)).toMatchObject({ id: 'Job_A', title: 'Unknown track', playable: false, addedAt: 1_700_000_000 });
	});
});
