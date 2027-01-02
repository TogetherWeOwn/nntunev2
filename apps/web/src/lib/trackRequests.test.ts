import { describe, expect, it } from 'vitest';
import { REQUEST_COST_NOTE, createdNotice, markRequested, quotaSpent, requestChip, requestAlbumHref, requestersLabel, trackRequestAction, trackRequestHint, trackRequestStateLabel, wantedLabel } from './trackRequests.js';

const state = (over: Partial<Parameters<typeof trackRequestAction>[0]> = {}) => ({
	available: false, request_id: null, request_status: null, supporting: false, open_request: false, ...over
});
const mine = (status: 'open' | 'declined' | 'fulfilled') =>
	({ request_id: 'r1', request_status: status, supporting: status === 'open' });
const DEC_1 = 1_796_083_200;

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
		expect(createdNotice('created', 'Coral', true)).toBe('Requested “Coral”.');
		expect(createdNotice('already_requested', 'Coral')).toBe('You’ve already requested “Coral”. No request was used.');
		const copy = [REQUEST_COST_NOTE, createdNotice('created', 'Coral'), createdNotice('joined', 'Coral'),
			trackRequestHint(state({ open_request: true, requesters: 2 })), trackRequestStateLabel('requested')].join(' ');
		expect(copy).not.toMatch(/vote|add your|free|already in the queue/i);
	});
});

describe('quota helpers', () => {

	it('treats only a capped, empty quota as spent', () => {
		expect(quotaSpent(null)).toBe(false);
		expect(quotaSpent({ limit: null, used: 9, remaining: null, resets_at: DEC_1 })).toBe(false);
		expect(quotaSpent({ limit: 5, used: 5, remaining: 0, resets_at: DEC_1 })).toBe(true);
		expect(quotaSpent({ limit: 0, used: 0, remaining: 0, resets_at: DEC_1 })).toBe(true);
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

describe('requestChip', () => {
	const row = { status: 'open', title: 'Low Tide', kind: 'release', mbid: '30000000-0000-4000-8000-000000000006' } as const;
	it('prefers the fulfilment state, then progress, then status', () => {
		expect(requestChip({ ...row, fulfilment: { state: 'pulling', reason: null, retry_version: null }, progress: 'queued' })).toEqual({ label: 'Downloading', tone: 'progress' });
		expect(requestChip({ ...row, fulfilment: { state: 'failed', reason: 'not_on_source', retry_version: 3 } })).toEqual({ label: 'Not available yet', tone: 'queued' });
		expect(requestChip({ ...row, fulfilment: { state: 'failed', reason: 'source_start_failed', retry_version: null } })).toEqual({ label: 'Failed', tone: 'failed' });
		expect(requestChip({ ...row, progress: 'not_found' })).toEqual({ label: 'Couldn’t find this one', tone: 'failed' });
		expect(requestChip({ ...row, progress: 'incomplete', playable: true })).toEqual({ label: 'Some songs missing', tone: 'queued' });
		expect(requestChip({ ...row, progress: 'incomplete', playable: false })).toEqual({ label: 'Not available yet', tone: 'queued' });
		expect(requestChip(row)).toEqual({ label: 'Open', tone: 'queued' });
		expect(requestChip({ status: 'declined' })).toEqual({ label: 'Declined', tone: 'declined' });
	});

	it('links only an available release, to its own album page', () => {
		expect(requestAlbumHref({ ...row, status: 'fulfilled' })).toBe('/album/30000000-0000-4000-8000-000000000006');
		expect(requestAlbumHref({ ...row, progress: 'incomplete', playable: true })).toBe('/album/30000000-0000-4000-8000-000000000006');
		expect(requestAlbumHref({ ...row, status: 'fulfilled', progress: 'incomplete', playable: false })).toBeNull();
		expect(requestAlbumHref(row)).toBeNull();
		expect(requestAlbumHref({ ...row, kind: 'recording', status: 'fulfilled' })).toBeNull();
	});
});

describe('wantedLabel', () => {
	const RELEASE = '0f2b8e5c-1c2d-4e3f-9a8b-7c6d5e4f3a21', place = { medium_no: 2, track_no: 1 };
	const edition = { title: 'Night Edition', disambiguation: 'deluxe', year: 2024 };
	it.each([
		[{ release_mbid: RELEASE, place, published: false, start_unconfirmed: false, edition }, 'Night Edition (deluxe), 2024 · disc 2 track 1'],
		[{ release_mbid: RELEASE, place, published: false, start_unconfirmed: true, edition },
			'Night Edition (deluxe), 2024 · disc 2 track 1 · its download couldn’t be confirmed and won’t be tried again, so upload this edition'],
		[{ release_mbid: null, place: null, published: false, start_unconfirmed: true, edition: null },
			'Any edition (none chosen) · its download couldn’t be confirmed and won’t be tried again, so upload any album with this song'],
		[{ release_mbid: RELEASE, place, published: true, start_unconfirmed: true, edition: { title: 'Night Edition', disambiguation: null, year: null } },
			'Night Edition · disc 2 track 1 · already published'],
		[{ release_mbid: RELEASE, place: null, published: false, start_unconfirmed: false, edition: null }, `Edition ${RELEASE} (name unavailable) · any position (none recorded)`],
		[{ release_mbid: null, place: null, published: false, start_unconfirmed: false, edition: null }, 'Any edition (none chosen)']
	])('names what is known of a choice and nothing it can’t', (choice, label) => {
		expect(wantedLabel(choice)).toBe(label);
	});
});
