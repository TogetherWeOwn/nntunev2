import { canonicalMetadata, findNeedle, literalId } from '../library/canonical-compare.js';

export interface QueueFilterTrack {
	id: string;
	title: string;
	titleIsFallback?: boolean;
	artist?: string | null;
}

function matchesIdArtistBoundary(id: string, artist: string, query: string): boolean {
	for (let boundary = query.indexOf(' '); boundary !== -1; boundary = query.indexOf(' ', boundary + 1)) {
		if (
			id.endsWith(query.slice(0, boundary)) &&
			artist.startsWith(canonicalMetadata(query.slice(boundary + 1)))
		) return true;
	}
	return false;
}

export function matchesQueueQuery(track: QueueFilterTrack, query: string): boolean {
	const needle = findNeedle(query);
	if (!needle.literal) return true;
	const artist = canonicalMetadata(track.artist ?? '');
	if (track.title?.trim() && !track.titleIsFallback) {
		return `${canonicalMetadata(track.title)} ${artist}`.includes(needle.canonical);
	}
	const id = literalId(track.id);
	return id.includes(needle.literal) || artist.includes(needle.canonical) ||
		matchesIdArtistBoundary(id, artist, needle.literal);
}
