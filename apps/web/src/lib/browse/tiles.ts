import type { IconName } from '../design/icons.js';

/** Genre and mood data is licence-blocked: while false, their tiles and pages stay dark and no API is called. */
export const GENRES_ENABLED = false;

export type BrowseTile = {
	id: string;
	title: string;
	href: string;
	icon: IconName;
	/** Degrees added to the accent's hue; keep clear of green. */
	hue: number;
	genres?: true;
};

export const BROWSE_TILES: readonly BrowseTile[] = [
	{ id: 'new', title: 'New on NNTune', href: '/library/tracks', icon: 'clock', hue: 0 },
	{ id: 'top-songs', title: 'Top songs', href: '/browse/charts/songs', icon: 'list-music', hue: 60 },
	{ id: 'top-albums', title: 'Top albums', href: '/browse/charts/albums', icon: 'disc-3', hue: 120 },
	{ id: 'trending', title: 'New and trending', href: '/browse/new-and-trending', icon: 'gauge', hue: 160 },
	{ id: 'genres', title: 'Genres', href: '/browse/genre/genres', icon: 'mic-vocal', hue: -50, genres: true },
	{ id: 'moods', title: 'Moods', href: '/browse/genre/moods', icon: 'heart', hue: 25, genres: true }
];

export const visibleTiles = (genresEnabled = GENRES_ENABLED) =>
	BROWSE_TILES.filter((tile) => genresEnabled || !tile.genres);
