import type { LibraryItem } from '../library/cache.js';

const SHELF_LIMIT = 5;

export interface DiscoveryCandidate {
	readonly user_id: string | null;
	readonly id: string;
	readonly release_mbid: string | null;
	readonly recording_mbids: readonly string[];
	readonly track_no: number | null;
	readonly title: string | null;
	readonly artist: string | null;
}

export type DiscoveryTrack = Pick<LibraryItem, 'id' | 'title' | 'artist'>;

export function toPublicDiscoveryTrack(candidate: DiscoveryCandidate): DiscoveryTrack | undefined {
	const { user_id, id, release_mbid, recording_mbids, track_no, title, artist } = candidate;
	if (
		user_id !== null || !release_mbid || track_no === null ||
		!recording_mbids.includes(id) || !title?.trim()
	) return;
	return { id: id.toLowerCase(), title, artist: artist ?? undefined };
}

export function selectDiscoveryTracks(candidates: readonly DiscoveryCandidate[]): DiscoveryTrack[] {
	const tracks = new Map<string, DiscoveryTrack>();
	for (const candidate of candidates) {
		const track = toPublicDiscoveryTrack(candidate);
		if (!track || tracks.has(track.id)) continue;
		tracks.set(track.id, track);
		if (tracks.size === SHELF_LIMIT) break;
	}
	return [...tracks.values()];
}
