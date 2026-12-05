import { describe, expect, it } from 'vitest';
import {
	formatTrackDuration, markRequested, noticeMessage, noticePlayHref, quotaSpent, quotaSummary, spentMessage, trackRequestAction,
	trackRequestHint
} from './trackRequests.js';
import type { RequestNotice } from './api/client.js';

const state = (over: Partial<Parameters<typeof trackRequestAction>[0]> = {}) => ({
	available: false, request_id: null, request_status: null, supporting: false, open_request: false, ...over
});
const mine = (status: 'open' | 'declined' | 'fulfilled') =>
	({ request_id: 'r1', request_status: status, supporting: status === 'open' });
const DEC_1 = 1_796_083_200; // 2026-12-01T00:00:00Z

describe('trackRequestAction', () => {
	it('maps availability and request state to one action and hint', () => {
		const cases = [
			[state({ available: true, ...mine('open'), open_request: true }), 'available', ''],
			[state({ ...mine('open'), open_request: true }), 'requested', ''],
			[state({ open_request: true }), 'vote', 'Requested by others — add your vote'],
			[state({ ...mine('declined'), open_request: true }), 'vote', 'Requested by others — add your vote'],
			[state({ ...mine('declined') }), 'request', 'Your last request was declined'],
			[state({ ...mine('fulfilled') }), 'request', 'Your last request was fulfilled'],
			[state(), 'request', '']
		] as const;
		for (const [input, action, hint] of cases) {
			expect(trackRequestAction(input)).toBe(action);
			expect(trackRequestHint(input)).toBe(hint);
		}
	});
});

describe('quota helpers', () => {
	it('summarises a monthly quota and the admin unlimited quota', () => {
		expect(quotaSummary({ limit: 5, used: 2, remaining: 3, resets_at: DEC_1 }))
			.toBe('3 of 5 requests left this month, resets 1 December 2026.');
		expect(quotaSummary({ limit: null, used: 4, remaining: null, resets_at: DEC_1 })).toBe('Unlimited requests (admin).');
	});

	it('treats only a capped, empty quota as spent', () => {
		expect(quotaSpent(null)).toBe(false);
		expect(quotaSpent({ limit: null, used: 9, remaining: null, resets_at: DEC_1 })).toBe(false);
		expect(quotaSpent({ limit: 5, used: 5, remaining: 0, resets_at: DEC_1 })).toBe(true);
		expect(quotaSpent({ limit: 0, used: 0, remaining: 0, resets_at: DEC_1 })).toBe(true);
	});

	it('dates the spent message from the quota, else the fallback', () => {
		expect(spentMessage({ limit: 5, used: 5, remaining: 0, resets_at: DEC_1 }, new Date(0)))
			.toBe("You've used this month's requests. They reset on 1 December 2026.");
		expect(spentMessage(null, new Date('2027-01-01T00:00:00Z'))).toContain('1 January 2027');
	});
});

describe('formatTrackDuration', () => {
	it('formats minutes and hours, and blanks unknown lengths', () => {
		expect(formatTrackDuration(187_000)).toBe('3:07');
		expect(formatTrackDuration(3_723_000)).toBe('1:02:03');
		expect(formatTrackDuration(null)).toBe('');
	});
});

describe('markRequested', () => {
	const release = {
		release: { mbid: 'rel', title: 'Low Tide', artist_name: null, year: null, ...state() },
		tracks: [
			{ recording_mbid: 'a', title: 'A', duration_ms: null, medium_no: 1, track_no: 1, ...state() },
			{ recording_mbid: 'b', title: 'B', duration_ms: null, medium_no: 1, track_no: 2, ...state({ open_request: true }) }
		]
	};
	const requested = { request_id: 'r1', request_status: 'open', supporting: true, open_request: true };

	it('marks only the matching release or track as requested by the caller', () => {
		expect(markRequested(release, { id: 'r1', kind: 'release', mbid: 'rel' }).release).toMatchObject(requested);
		const tracks = markRequested(release, { id: 'r1', kind: 'recording', mbid: 'b' }).tracks;
		expect(tracks[1]).toMatchObject(requested);
		expect(tracks[0]).toBe(release.tracks[0]);
		expect(trackRequestAction(tracks[1])).toBe('requested');
	});

	it('returns the release unchanged when nothing matches', () => {
		expect(markRequested(release, { id: 'r1', kind: 'recording', mbid: 'rel' })).toBe(release);
		expect(markRequested(release, { id: 'r1', kind: 'release', mbid: 'a' })).toBe(release);
	});
});

describe('request notices', () => {
	const MBID = 'a1b2c3d4-e5f6-4789-8abc-def012345678';
	const base: RequestNotice = {
		request_id: 'r1', kind: 'recording', mbid: MBID, title: 'Coral', artist_name: 'North Harbor', outcome: 'ready', created_at: 1
	};

	it('says plainly that a request is ready or could not be found, and that the unit came back', () => {
		expect(noticeMessage(base)).toBe('Coral by North Harbor is ready to play.');
		expect(noticeMessage({ ...base, artist_name: null })).toBe('Coral is ready to play.');
		expect(noticeMessage({ ...base, outcome: 'not_found' }))
			.toBe('We couldn’t find Coral by North Harbor. Your request was returned to your allowance.');
		expect(noticeMessage({ ...base, outcome: 'not_found' }).toLowerCase()).not.toContain('sonari');
	});

	it('links a track to its library entry and a release to its album', () => {
		expect(noticePlayHref(base)).toBe(`/library?track=${MBID}&t=0`);
		expect(noticePlayHref({ ...base, kind: 'release', title: 'Low Tide & Co' })).toBe('/library?album=Low%20Tide%20%26%20Co');
	});
});
