import { describe, expect, it, vi } from 'vitest';
import { ApiError } from '../api/client.js';
import type { ListenerOwner } from '../listener/ownership.js';
import { loadRecentPlays, recentPlayTitles, unlistedPlayItems } from './recent-plays.js';

const play = { play_id: 'Play_A', track_id: 'Job_A', played_at: 1_700_000_000, stream_seconds: 0 };

function client(payload: unknown) {
	return { get: vi.fn(async (_path: string) => payload) };
}

describe('loadRecentPlays', () => {
	it('keeps the server order, repeated tracks and exact ID case', async () => {
		const api = client({ items: [play, { ...play, play_id: 'Play_B' }, { ...play, track_id: 'job_a' }] });
		const result = await loadRecentPlays(api);
		expect(api.get).toHaveBeenCalledExactlyOnceWith('/v1/me/history');
		expect(result.map((row) => row.key)).toEqual(['Job_A:Play_A', 'Job_A:Play_B', 'job_a:Play_A']);
		expect(result[0].playedAt.toISOString()).toBe('2023-11-14T22:13:20.000Z');
	});

	it.each([
		null, { items: [null] }, { items: [play, play] },
		{ items: Array.from({ length: 51 }, (_, i) => ({ ...play, play_id: `play_${i}` })) },
		{ items: [{ ...play, track_id: 'job/path' }] },
		{ items: [{ ...play, played_at: 253_402_300_800 }] }
	])('refuses malformed or oversized history', async (payload) => {
		await expect(loadRecentPlays(client(payload))).rejects.toThrow('Invalid listening history');
	});
});

const recordingA = '00000000-0000-4000-8000-000000000001';

it('labels exact job and recording IDs for a single linked recording', () => {
	const titles = recentPlayTitles([
		{ id: recordingA, occurrence_key: 'Job_A:1', recording_mbids: [recordingA], title: 'First' }
	]);
	expect(titles.get('Job_A')).toBe('First');
	expect(titles.has('job_a')).toBe(false);
	expect(titles.get(recordingA)).toBe('First');
});

it('drops conflicting titles for an exact recording ID', () => {
	const titles = recentPlayTitles([
		{ id: recordingA, occurrence_key: 'Job_A:1', recording_mbids: [recordingA], title: 'First' },
		{ id: recordingA, occurrence_key: 'Job_B:1', recording_mbids: [recordingA], title: 'Second' }
	]);
	expect(titles.has(recordingA)).toBe(false);
});

describe('unlistedPlayItems', () => {
	const mbid = (n: number) => `00000000-0000-4000-8000-00000000001${n}`;
	const played = (trackId: string, recordingMbid?: string) => ({ key: trackId, trackId, ...(recordingMbid && { recordingMbid }), playedAt: new Date(0) });
	const refusal = (status: number) => new ApiError(status, 'refused', 'refused');
	const lookUp = (answers: Record<string, unknown>, plays: ReturnType<typeof played>[], listed = new Map<string, unknown>()) => {
		const get = vi.fn(async (path: string) => {
			const answer = answers[path.slice('/v1/tracks/'.length)] ?? refusal(404);
			if (answer instanceof Error) throw answer;
			await new Promise((resolve) => setTimeout(resolve)); // A refusal arrives before the songs do.
			return answer;
		});
		const owner = { api: { get }, own: <T>(value: T) => value } as unknown as ListenerOwner;
		return { get, items: unlistedPlayItems(owner, plays, listed, new AbortController().signal) };
	};

	it('looks up only the songs the library leaves out, by recording or else by the played id', async () => {
		const { get, items } = lookUp({
			[mbid(1)]: { mbid: mbid(1), track_id: mbid(9), title: 'Published', available: true },
			[mbid(2)]: { mbid: mbid(2), title: 'By recording', available: true }
		}, [played('track', mbid(1)), played('track', mbid(1)), played(mbid(2)), played('listed', mbid(3)), played('Job_A')], new Map([['listed', {}]]));
		expect([...await items].map(([id, item]) => [id, item.id, item.title])).toEqual([['track', mbid(9), 'Published'], [mbid(2), mbid(2), 'By recording']]);
		expect(get.mock.calls.map(([path]) => path)).toEqual([`/v1/tracks/${mbid(1)}`, `/v1/tracks/${mbid(2)}`]);
	});

	it('leaves out a song that no longer plays', async () => {
		const { items } = lookUp({ [mbid(1)]: { mbid: mbid(1), title: 'Withdrawn', available: false } }, [played(mbid(1))]);
		expect([...(await items).keys()]).toEqual([]);
	});

	it('keeps every other song when the first lookup fails', async () => {
		const songs = [2, 3, 4, 5, 6].map(mbid);
		const { items } = lookUp({
			[mbid(1)]: refusal(503), ...Object.fromEntries(songs.map((id) => [id, { mbid: id, title: 'Found', available: true }]))
		}, [mbid(1), ...songs].map((id) => played(id)));
		expect([...(await items).keys()]).toEqual(songs);
	});

	it('reports a session that ended', async () => {
		await expect(lookUp({ [mbid(1)]: refusal(401) }, [played(mbid(1))]).items).rejects.toMatchObject({ status: 401 });
	});
});
