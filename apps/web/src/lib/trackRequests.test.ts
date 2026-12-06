import { describe, expect, it } from 'vitest';
import { REQUEST_COST_NOTE, createdNotice, requestersLabel, formatTrackDuration, markRequested, quotaSpent, quotaSummary, spentMessage, trackRequestAction, trackRequestHint, trackRequestStateLabel } from './trackRequests.js';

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
			[state({ open_request: true }), 'request', ''],
			[state({ ...mine('declined'), open_request: true }), 'request', 'Your last request was declined'],
			[state({ open_request: true, requesters: 3 }), 'request', '3 members asked for this'],
			[state({ ...mine('declined'), requesters: 1 }), 'request', 'Your last request was declined · 1 member asked for this'],
			[state({ ...mine('open'), open_request: true, requesters: 2 }), 'requested', '2 members asked for this'],
			[state({ available: true, requesters: 2 }), 'available', ''],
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

describe('request wording', () => {
	it('keeps Request on a song other members asked for, and says it costs one request', () => {
		const crowd = state({ open_request: true, requesters: 3 });
		expect(trackRequestAction(crowd)).toBe('request');
		expect(requestersLabel(crowd)).toBe('3 members asked for this');
		expect(requestersLabel(state())).toBe('');
		expect(REQUEST_COST_NOTE).toBe('Each request uses 1 of your monthly requests, even if other members already asked for the same song.');
	});

	it('shows a library track as playable, never as a request', () => {
		expect(trackRequestAction(state({ available: true, open_request: true, requesters: 4 }))).toBe('available');
		expect(trackRequestStateLabel('available')).toBe('In your library');
		expect(trackRequestStateLabel('request')).toBe('');
	});

	it('words each create outcome without promising a free vote or a skipped duplicate', () => {
		expect(createdNotice('created', 'Coral')).toBe('Requested “Coral”. This used 1 of your requests this month.');
		expect(createdNotice('joined', 'Coral')).toBe('Requested “Coral”. This used 1 of your requests this month.');
		expect(createdNotice('already_requested', 'Coral')).toBe('You’ve already requested “Coral”. No request was used.');
		const copy = [REQUEST_COST_NOTE, createdNotice('created', 'Coral'), createdNotice('joined', 'Coral'),
			trackRequestHint(state({ open_request: true, requesters: 2 })), trackRequestStateLabel('requested')].join(' ');
		expect(copy).not.toMatch(/vote|add your|free|already in the queue/i);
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
	const created = { id: 'r1', outcome: 'created' } as const;

	it('marks only the matching release or track as requested by the caller', () => {
		expect(markRequested(release, { ...created, kind: 'release', mbid: 'rel' }).release).toMatchObject(requested);
		const tracks = markRequested(release, { ...created, kind: 'recording', mbid: 'b' }).tracks;
		expect(tracks[1]).toMatchObject(requested);
		expect(tracks[0]).toBe(release.tracks[0]);
		expect(trackRequestAction(tracks[1])).toBe('requested');
	});

	it('counts the caller as one more asker, once', () => {
		const counted = { ...release, tracks: [{ ...release.tracks[1], requesters: 2 }] };
		const track = markRequested(counted, { ...created, kind: 'recording', mbid: 'b' }).tracks[0];
		expect(track).toMatchObject({ supporting: true, requesters: 3 });
		const again = markRequested({ ...counted, tracks: [track] }, { id: 'r1', outcome: 'already_requested', kind: 'recording', mbid: 'b' }).tracks[0];
		expect(again).toMatchObject({ supporting: true, requesters: 3 });
	});

	it('returns the release unchanged when nothing matches', () => {
		expect(markRequested(release, { ...created, kind: 'recording', mbid: 'rel' })).toBe(release);
		expect(markRequested(release, { ...created, kind: 'release', mbid: 'a' })).toBe(release);
	});
});
