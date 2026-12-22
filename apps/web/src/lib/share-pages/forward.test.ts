import { describe, expect, it } from 'vitest';
import { ApiError } from '#lib/api/errors.js';
import { forwardTarget } from './forward.js';

const MBID = '5b11f4ce-a62d-471e-81fc-a69a8278c7da';
const TRACK_ID = '11111111-2222-4333-8444-555555555555';
const signal = new AbortController().signal;
const reading = (row: unknown) => ({ get: async <T>() => row as T });
const missing = { get: async () => { throw new ApiError(404, 'not_found', 'not found'); } };

describe('forwardTarget', () => {
	it('sends a playable song to its page, or to the library track at the shared time', async () => {
		expect(await forwardTarget(reading({}), 'track', MBID, null, signal)).toBe(`/track/${MBID}`);
		expect(await forwardTarget(reading({}), 'track', MBID, 'nope', signal)).toBe(`/track/${MBID}`);
		expect(await forwardTarget(reading({ track_id: TRACK_ID }), 'track', MBID, '1:30', signal)).toBe(`/library/tracks?track=${TRACK_ID}&t=90`);
		expect(await forwardTarget(reading({}), 'track', MBID, '90', signal)).toBe(`/track/${MBID}`);
	});

	it('keeps an unknown or unplayable song on the landing, with the release and position it is listed on', async () => {
		expect(await forwardTarget(missing, 'track', MBID, null, signal)).toBeNull();
		expect(await forwardTarget(reading({ available: false }), 'track', MBID, null, signal)).toEqual({});
		const row = { available: false, release_mbid: TRACK_ID.toUpperCase(), medium_no: 2, track_no: 1 };
		expect(await forwardTarget(reading(row), 'track', MBID, null, signal)).toEqual({ release: TRACK_ID, place: { medium_no: 2, track_no: 1 } });
	});

	it('sends other kinds straight to their page without reading anything', async () => {
		const never = { get: async () => { throw new Error('unexpected read'); } };
		for (const kind of ['album', 'artist', 'playlist'] as const) expect(await forwardTarget(never, kind, MBID, '30', signal)).toBe(`/${kind}/${MBID}`);
	});
});
