/**
 * Pure presentation helpers for missing-track requests
 * (`docs/track-requests.md`). The page owns network and focus; these map
 * the Worker's state fields to what a member sees.
 */

import type {
	CreatedTrackRequest, RequestFulfilment, RequestProgress, TrackRequest, TrackRequestQuota, TrackRequestRelease, TrackRequestState,
	TrackRequestStatus
} from './api/client.js';
import { formatUtcDate, trackRequestsSpentMessage } from './billing/planLimit.js';
import { artUrl } from './library/art.js';

/**
 * - `available`: in the library, play it; there is nothing to request.
 * - `requested`: the caller backs an open request.
 * - `request`: the caller can ask. Every ask uses one of their monthly
 *   requests, even when other members already asked for the same song.
 */
export type TrackRequestAction = 'available' | 'requested' | 'request';

export function trackRequestAction(state: TrackRequestState): TrackRequestAction {
	if (state.available) return 'available';
	return state.supporting ? 'requested' : 'request';
}

/** Shown with the quota: asking is never free, and a crowd does not make it so. */
export const REQUEST_COST_NOTE = 'Each request uses 1 of your monthly requests, even if other members already asked for the same song.';

/** What a row says in place of a Request button; empty when the button is shown. */
export function trackRequestStateLabel(action: TrackRequestAction): string {
	return action === 'available' ? 'In your library' : action === 'requested' ? 'Requested' : '';
}

/** "3 members asked for this"; empty when nobody has, or the API did not say. */
export function requestersLabel(state: Pick<TrackRequestState, 'requesters'>): string {
	const count = state.requesters ?? 0;
	return count > 0 ? `${count} ${count === 1 ? 'member' : 'members'} asked for this` : '';
}

/** Context shown beside a row's request state; empty when there is none. */
export function trackRequestHint(state: TrackRequestState): string {
	const last = trackRequestAction(state) === 'request' && state.request_status !== null
		? `Your last request was ${TRACK_REQUEST_STATUS_LABELS[state.request_status].toLowerCase()}` : '';
	return [last, trackRequestAction(state) === 'available' ? '' : requestersLabel(state)].filter(Boolean).join(' · ');
}

/** The sentence for a confirmed create. Only a request the caller already backed is free; an unlimited admin spends nothing to count. */
export function createdNotice(outcome: CreatedTrackRequest['outcome'], title: string, unlimited = false): string {
	return outcome === 'already_requested' ? `You’ve already requested “${title}”. No request was used.`
		: unlimited ? `Requested “${title}”.` : `Requested “${title}”. This used 1 of your requests this month.`;
}

/**
 * Apply a confirmed create (created, joined or already requested) to the
 * matching release or track, so its Request button goes away before any
 * refresh. Returns the release unchanged when nothing matches.
 */
export function markRequested(shown: TrackRequestRelease, created: Pick<CreatedTrackRequest, 'id' | 'kind' | 'mbid' | 'outcome'>): TrackRequestRelease {
	const mark = <T extends TrackRequestState>(state: T): T => ({
		...state, request_id: created.id, request_status: 'open', supporting: true, open_request: true,
		// The refresh settles the exact count; until then a new asker adds one.
		...(state.requesters === undefined || state.supporting || created.outcome === 'already_requested' ? {} : { requesters: state.requesters + 1 })
	});
	if (created.kind === 'release')
		return shown.release.mbid === created.mbid ? { ...shown, release: mark(shown.release) } : shown;
	if (!shown.tracks.some((track) => track.recording_mbid === created.mbid)) return shown;
	return { ...shown, tracks: shown.tracks.map((track) => track.recording_mbid === created.mbid ? mark(track) : track) };
}

/** Whether a new request would be refused for quota. Admins never are. */
export function quotaSpent(quota: TrackRequestQuota | null): boolean {
	return quota !== null && quota.remaining !== null && quota.remaining <= 0;
}

/** Quota line: "3 of 5 requests left this month, resets 1 December 2026." */
export function quotaSummary(quota: TrackRequestQuota): string {
	if (quota.limit === null || quota.remaining === null) return 'Unlimited requests (admin).';
	const noun = quota.limit === 1 ? 'request' : 'requests';
	return `${quota.remaining} of ${quota.limit} ${noun} left this month, resets ${formatUtcDate(resetDate(quota))}.`;
}

export function resetDate(quota: Pick<TrackRequestQuota, 'resets_at'>): Date {
	return new Date(quota.resets_at * 1000);
}

/** The spent-quota sentence, dated from the quota when one is known. */
export function spentMessage(quota: TrackRequestQuota | null, fallback: Date): string {
	return trackRequestsSpentMessage(quota ? resetDate(quota) : fallback);
}

export const TRACK_REQUEST_PROGRESS_LABELS: Record<RequestProgress, string> = {
	queued: 'Queued',
	fetching: 'Fetching',
	ready: 'Ready to play',
	not_found: 'Couldn’t find this one'
};

export const TRACK_REQUEST_STATUS_LABELS: Record<TrackRequestStatus, string> = {
	open: 'Open',
	fulfilled: 'Fulfilled',
	declined: 'Declined'
};

export const TRACK_REQUEST_FULFILMENT_LABELS: Record<RequestFulfilment['state'], string> = {
	queued: 'Queued', matching: 'Matching with MusicBrainz', needs_review: 'Match needs review',
	fetching: 'Fetching', pulling: 'Downloading', ingesting: 'Adding to library',
	failed: 'Failed', playable: 'Available'
};

export type RequestTone = 'queued' | 'progress' | 'available' | 'declined' | 'failed';

const FULFILMENT_TONES: Record<RequestFulfilment['state'], RequestTone> = {
	queued: 'queued', matching: 'progress', needs_review: 'progress', fetching: 'progress', pulling: 'progress',
	ingesting: 'progress', failed: 'failed', playable: 'available'
};
const PROGRESS_TONES: Record<RequestProgress, RequestTone> = { queued: 'queued', fetching: 'progress', ready: 'available', not_found: 'failed' };
const STATUS_TONES: Record<TrackRequestStatus, RequestTone> = { open: 'queued', fulfilled: 'available', declined: 'declined' };

/** The chip for a request: the most specific state the Worker reported, then its tone. */
export function requestChip(row: Pick<TrackRequest, 'fulfilment' | 'progress' | 'status'>): { label: string; tone: RequestTone } {
	// The source does not carry it yet; the Worker looks again once a week.
	if (row.fulfilment?.state === 'failed' && row.fulfilment.reason === 'not_on_source') return { label: 'Not available yet', tone: 'queued' };
	if (row.fulfilment) return { label: TRACK_REQUEST_FULFILMENT_LABELS[row.fulfilment.state], tone: FULFILMENT_TONES[row.fulfilment.state] };
	if (row.progress) return { label: TRACK_REQUEST_PROGRESS_LABELS[row.progress], tone: PROGRESS_TONES[row.progress] };
	return { label: TRACK_REQUEST_STATUS_LABELS[row.status], tone: STATUS_TONES[row.status] };
}

/** Release art; a track request names a recording, which has none. */
export const requestArt = (kind: 'release' | 'recording', mbid: string) =>
	kind === 'release' ? artUrl('release', mbid, 250) : null;

/** Where an available release request is found; the library filters its albums by title. */
export const requestLibraryHref = (row: Pick<TrackRequest, 'kind' | 'title' | 'fulfilment' | 'progress' | 'status'>) =>
	row.kind === 'release' && requestChip(row).tone === 'available' ? `/library?${new URLSearchParams({ album: row.title })}` : null;

/** "3:07" (or "1:02:03"); empty when the mirror has no length. */
export function formatTrackDuration(ms: number | null): string {
	if (ms === null || !Number.isFinite(ms) || ms < 0) return '';
	const total = Math.round(ms / 1000);
	const hours = Math.floor(total / 3600);
	const minutes = Math.floor((total % 3600) / 60);
	const seconds = String(total % 60).padStart(2, '0');
	return hours > 0 ? `${hours}:${String(minutes).padStart(2, '0')}:${seconds}` : `${minutes}:${seconds}`;
}
