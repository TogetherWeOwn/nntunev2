import { expect, test } from 'vitest';
import { memberAlbums } from './member-albums.js';

test('groups saved tracks by release and preserves their library order', () => {
	const tracks = [
		{ id: 'later', release: ' Glass ', artist: 'Echo', release_mbid: 'ABC' },
		{ id: 'first', release: 'Glass', artist: 'Echo', release_mbid: 'abc' },
		{ id: 'other', release: 'Glass', artist: 'Echo', release_mbid: 'def' },
		{ id: 'untitled', release: ' ' }
	];
	const albums = memberAlbums(tracks);
	expect(albums.map(({ title, tracks }) => [title, tracks.map(({ id }) => id)])).toEqual([
		['Glass', ['later', 'first']],
		['Glass', ['other']]
	]);
});

test('groups older tracks using canonical album and artist metadata', () => {
	const tracks = [
		{ id: 'composed', release: 'Café', artist: 'Echo' },
		{ id: 'decomposed', release: 'CAFE\u0301', artist: 'echo' },
		{ id: 'separate', release: 'Café', artist: 'Beta' }
	];
	expect(memberAlbums(tracks).map(({ tracks }) => tracks.map(({ id }) => id))).toEqual([
		['composed', 'decomposed'],
		['separate']
	]);
});

test('names a compilation by its release artist, not a track performer', () => {
	const tracks = [{ id: 'kicks', release: 'Now Hits', artist: 'Foster the People', album_artist: 'Various Artists', release_mbid: 'abc' }];
	expect(memberAlbums(tracks)[0].artist).toBe('Various Artists');
});
