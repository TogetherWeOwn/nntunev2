import { ApiError } from '../api/client.js';
import { readTrack, type CatalogueTrack } from '../catalogue/client.js';
import type { ListenerOwner, Owned } from '../listener/ownership.js';
import { toLibraryItems, type LibraryItem } from './cache.js';

export interface RecentPlay {
	key: string;
	trackId: string;
	recordingMbid?: string;
	playedAt: Date;
}

const MAX_PLAYS = 50;
const PLAY_ID = /^[A-Za-z0-9_-]{1,512}$/;
const MAX_UNIX_SECONDS = 253_402_300_799;

function isId(value: unknown): value is string {
	return typeof value === 'string' && PLAY_ID.test(value);
}

export async function loadRecentPlays(client: {
	get(path: string, query?: undefined, signal?: AbortSignal): Promise<unknown>;
}, signal?: AbortSignal): Promise<RecentPlay[]> {
	const payload = await (signal ? client.get('/v1/me/history', undefined, signal) : client.get('/v1/me/history'));
	const items = (payload as { items?: unknown } | null)?.items;
	if (!Array.isArray(items) || items.length > MAX_PLAYS) throw new Error('Invalid listening history');
	const keys = new Set<string>();
	return items.map((item: unknown) => {
		const { play_id, track_id, recording_mbid, played_at } = (item ?? {}) as Record<string, unknown>;
		if (!isId(play_id) || !isId(track_id) || typeof played_at !== 'number' ||
			!Number.isSafeInteger(played_at) || played_at < 0 || played_at > MAX_UNIX_SECONDS) {
			throw new Error('Invalid listening history');
		}
		const key = `${track_id}:${play_id}`;
		if (keys.has(key)) throw new Error('Invalid listening history');
		keys.add(key);
		return {
			key, trackId: track_id, ...(typeof recording_mbid === 'string' && { recordingMbid: recording_mbid }),
			playedAt: new Date(played_at * 1000)
		};
	});
}

export function recentPlayItems(payload: unknown): Map<string, LibraryItem> {
	const found = new Map<string, { item: LibraryItem; title: string }>();
	const ambiguous = new Set<string>();
	for (const row of toLibraryItems(payload) ?? []) {
		const title = typeof row.title === 'string' ? row.title.trim() : '';
		if (!title) continue;
		const recordings = row.recording_mbids;
		const jobId = Array.isArray(recordings) && recordings.length === 1 && recordings[0] === row.id
			&& typeof row.occurrence_key === 'string' ? row.occurrence_key.split(':')[0] : '';
		for (const id of [row.id, jobId]) {
			if (!id || ambiguous.has(id)) continue;
			if (found.has(id) && found.get(id)?.title !== title) {
				found.delete(id);
				ambiguous.add(id);
			} else {
				found.set(id, { item: row, title });
			}
		}
	}
	return new Map([...found].map(([id, { item }]) => [id, item]));
}

/** `/v1/library` lists only the newest songs. This looks up the plays it leaves out and keeps the ones that still play. */
export async function unlistedPlayItems(
	owner: ListenerOwner, plays: readonly RecentPlay[], listed: ReadonlyMap<string, unknown>, signal: AbortSignal
): Promise<Map<string, Owned<LibraryItem>>> {
	const recordings = new Map(plays.filter(({ trackId }) => !listed.has(trackId)).map((play) => [play.trackId, play.recordingMbid ?? play.trackId]));
	const found = new Map<string, Owned<CatalogueTrack> | null>();
	const todo = [...new Set(recordings.values())];
	const lane = async () => {
		for (let mbid = todo.shift(); mbid && !signal.aborted; mbid = todo.shift()) {
			try {
				found.set(mbid, await readTrack(owner, mbid, signal));
			} catch (error) {
				if (error instanceof ApiError && error.status === 401) throw error;
			}
		}
	};
	await Promise.all(Array.from({ length: 4 }, lane));
	return new Map([...recordings].flatMap(([trackId, recording]) => {
		const track = found.get(recording);
		if (!track?.available) return [];
		const { mbid, track_id, title, artist, artist_mbid, release, release_mbid, duration_ms, art_url } = track;
		return [[trackId, owner.own<LibraryItem>({
			id: track_id ?? mbid, recording_mbids: [mbid], title, ...(artist && { artist }), artist_mbid, release, release_mbid, duration_ms, art_url
		})] as const];
	}));
}

export function recentPlayTitles(payload: unknown): Map<string, string> {
	return new Map([...recentPlayItems(payload)].map(([id, item]) => [id, (item.title ?? '').trim()]));
}
