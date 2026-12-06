import { describe, expect, it } from 'vitest';
import { createdNotice, formatTrackDuration, markRequested, quotaSpent, quotaSummary, spentMessage, trackRequestAction, trackRequestHint, trackRequestStateLabel } from './trackRequests.js';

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
			[state({ open_request: true }), 'queued', ''],
			[state({ ...mine('declined'), open_request: true }), 'queued', ''],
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

describe('already-queued wording', () => {
	it('never offers a vote or a Request button on a request someone else opened', () => {
		const queued = state({ open_request: true });
		expect(trackRequestAction(queued)).toBe('queued');
		expect(trackRequestStateLabel('queued')).toBe('Already in the queue');
		expect(trackRequestStateLabel('available')).toBe('Available');
		expect(trackRequestStateLabel('requested')).toBe('Requested');
		expect(trackRequestStateLabel('request')).toBe('');
		const copy = [trackRequestHint(queued), trackRequestStateLabel('queued'), createdNotice('already_requested', 'Coral')].join(' ');
		expect(copy).not.toMatch(/vote|add your|You.ve already requested/i);
	});

	it('words each create outcome without a vote or a claim the caller backs it', () => {
		expect(createdNotice('created', 'Coral')).toBe('Requested “Coral”.');
		expect(createdNotice('joined', 'Coral')).toBe('Requested “Coral”.');
		expect(createdNotice('already_requested', 'Coral')).toBe('“Coral” is already in the queue. No request was used.');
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

	it('records an already-open request without making the caller its supporter', () => {
		const track = markRequested(release, { id: 'other', outcome: 'already_requested', kind: 'recording', mbid: 'a' }).tracks[0];
		expect(track).toMatchObject({ supporting: false, open_request: true, request_id: null, request_status: null });
		expect(trackRequestAction(track)).toBe('queued');
	});

	it('returns the release unchanged when nothing matches', () => {
		expect(markRequested(release, { ...created, kind: 'recording', mbid: 'rel' })).toBe(release);
		expect(markRequested(release, { ...created, kind: 'release', mbid: 'a' })).toBe(release);
	});
});
