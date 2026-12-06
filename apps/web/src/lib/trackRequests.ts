/**
 * Pure presentation helpers for missing-track requests
 * (`docs/track-requests.md`). The page owns network and focus; these map
 * the Worker's state fields to what a member sees.
 */

import type {
	CreatedTrackRequest, RequestProgress, TrackRequestQuota, TrackRequestRelease, TrackRequestState, TrackRequestStatus
} from './api/client.js';
import { formatUtcDate, trackRequestsSpentMessage } from './billing/planLimit.js';

/**
 * - `available`: playable now, no action.
 * - `requested`: the caller backs an open request.
 * - `queued`: someone else's request is already open. Asking would add
 *   nothing and spend nothing, so there is no button.
 * - `request`: nothing open; the caller can start a request.
 */
export type TrackRequestAction = 'available' | 'requested' | 'queued' | 'request';

export function trackRequestAction(state: TrackRequestState): TrackRequestAction {
	if (state.available) return 'available';
	if (state.supporting) return 'requested';
	return state.open_request ? 'queued' : 'request';
}

/** What a row says in place of a Request button; empty when the button is shown. */
export function trackRequestStateLabel(action: TrackRequestAction): string {
	return action === 'available' ? 'Available' : action === 'requested' ? 'Requested' : action === 'queued' ? 'Already in the queue' : '';
}

/** Context shown beside a Request button; empty when there is none. */
export function trackRequestHint(state: TrackRequestState): string {
	if (trackRequestAction(state) !== 'request' || state.request_status === null) return '';
	return `Your last request was ${TRACK_REQUEST_STATUS_LABELS[state.request_status].toLowerCase()}`;
}

/** The sentence for a confirmed create. An already-open request is never described as the caller's own. */
export function createdNotice(outcome: CreatedTrackRequest['outcome'], title: string): string {
	return outcome === 'already_requested' ? `“${title}” is already in the queue. No request was used.` : `Requested “${title}”.`;
}

/**
 * Apply a confirmed create to the matching release or track, so its Request
 * button goes away before any refresh. A new request makes the caller its
 * supporter; `already_requested` only records that one is open, because it
 * may be another member's and the refresh settles whose. Returns the release
 * unchanged when nothing matches.
 */
export function markRequested(shown: TrackRequestRelease, created: Pick<CreatedTrackRequest, 'id' | 'kind' | 'mbid' | 'outcome'>): TrackRequestRelease {
	const mark = <T extends TrackRequestState>(state: T): T => created.outcome === 'already_requested'
		? { ...state, open_request: true }
		: { ...state, request_id: created.id, request_status: 'open', supporting: true, open_request: true };
	if (created.kind === 'release')
		return shown.release.mbid === created.mbid ? { ...shown, release: mark(shown.release) } : shown;
	if (!shown.tracks.some((track) => track.recording_mbid === created.mbid)) return shown;
	return { ...shown, tracks: shown.tracks.map((track) => track.recording_mbid === created.mbid ? mark(track) : track) };
}

/** Whether a new request or vote would be refused for quota. Admins never are. */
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

/** "3:07" (or "1:02:03"); empty when the mirror has no length. */
export function formatTrackDuration(ms: number | null): string {
	if (ms === null || !Number.isFinite(ms) || ms < 0) return '';
	const total = Math.round(ms / 1000);
	const hours = Math.floor(total / 3600);
	const minutes = Math.floor((total % 3600) / 60);
	const seconds = String(total % 60).padStart(2, '0');
	return hours > 0 ? `${hours}:${String(minutes).padStart(2, '0')}:${seconds}` : `${minutes}:${seconds}`;
}
