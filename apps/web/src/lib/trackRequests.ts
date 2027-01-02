import {
	editionTitle, type CreatedTrackRequest, type RequestFulfilment, type RequestProgress, type TrackRequest, type TrackRequestQuota,
	type TrackRequestRelease, type TrackRequestState, type TrackRequestStatus, type WantedChoice
} from './api/client.js';
import { formatUtcDate, trackRequestsSpentMessage } from './billing/planLimit.js';
import { artUrl } from './library/art.js';

export type TrackRequestAction = 'available' | 'requested' | 'request';

export function trackRequestAction(state: TrackRequestState): TrackRequestAction {
	if (state.available) return 'available';
	return state.supporting ? 'requested' : 'request';
}

export const REQUEST_COST_NOTE = 'Each request uses 1 of your monthly requests, even if other members already asked for the same song.';

export function trackRequestStateLabel(action: TrackRequestAction): string {
	return action === 'available' ? 'In your library' : action === 'requested' ? 'Requested' : '';
}

export function requestersLabel(state: Pick<TrackRequestState, 'requesters'>): string {
	const count = state.requesters ?? 0;
	return count > 0 ? `${count} ${count === 1 ? 'member' : 'members'} asked for this` : '';
}

export function trackRequestHint(state: TrackRequestState): string {
	const last = trackRequestAction(state) === 'request' && state.request_status !== null
		? `Your last request was ${TRACK_REQUEST_STATUS_LABELS[state.request_status].toLowerCase()}` : '';
	return [last, trackRequestAction(state) === 'available' ? '' : requestersLabel(state)].filter(Boolean).join(' · ');
}

export function createdNotice(outcome: CreatedTrackRequest['outcome'], title: string, unlimited = false): string {
	return outcome === 'already_requested' ? `You’ve already requested “${title}”. No request was used.`
		: unlimited ? `Requested “${title}”.` : `Requested “${title}”. This used 1 of your requests this month.`;
}

export function markRequested(shown: TrackRequestRelease, created: Pick<CreatedTrackRequest, 'id' | 'kind' | 'mbid' | 'outcome'>): TrackRequestRelease {
	const mark = <T extends TrackRequestState>(state: T): T => ({
		...state, request_id: created.id, request_status: 'open', supporting: true, open_request: true,
		...(state.requesters === undefined || state.supporting || created.outcome === 'already_requested' ? {} : { requesters: state.requesters + 1 })
	});
	if (created.kind === 'release')
		return shown.release.mbid === created.mbid ? { ...shown, release: mark(shown.release) } : shown;
	if (!shown.tracks.some((track) => track.recording_mbid === created.mbid)) return shown;
	return { ...shown, tracks: shown.tracks.map((track) => track.recording_mbid === created.mbid ? mark(track) : track) };
}

export function quotaSpent(quota: TrackRequestQuota | null): boolean {
	return quota !== null && quota.remaining !== null && quota.remaining <= 0;
}

export function quotaSummary(quota: TrackRequestQuota): string {
	if (quota.limit === null || quota.remaining === null) return 'Unlimited requests (admin).';
	const noun = quota.limit === 1 ? 'request' : 'requests';
	return `${quota.remaining} of ${quota.limit} ${noun} left this month, resets ${formatUtcDate(resetDate(quota))}.`;
}

export function resetDate(quota: Pick<TrackRequestQuota, 'resets_at'>): Date {
	return new Date(quota.resets_at * 1000);
}

export function spentMessage(quota: TrackRequestQuota | null, fallback: Date): string {
	return trackRequestsSpentMessage(quota ? resetDate(quota) : fallback);
}

export const TRACK_REQUEST_PROGRESS_LABELS: Record<RequestProgress, string> = {
	queued: 'Queued',
	fetching: 'Fetching',
	ready: 'Ready to play',
	incomplete: 'Some songs missing',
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

export const placeLabel = (place: WantedChoice['place']) =>
	place ? `disc ${place.medium_no} track ${place.track_no}` : 'any position (none recorded)';

/** The owner's one way on once a download was sent for and never confirmed. */
export const uploadInstead = (what: string) => `its download couldn’t be confirmed and won’t be tried again, so upload ${what}`;

/** A choice as the owner reads it: which edition, where on it, and whether anything is left to upload. */
export function wantedLabel({ release_mbid, place, published, start_unconfirmed, edition }: WantedChoice): string {
	const parts = !release_mbid ? ['Any edition (none chosen)']
		: [edition ? [editionTitle(edition.title, edition.disambiguation), edition.year].filter(Boolean).join(', ')
			: `Edition ${release_mbid} (name unavailable)`, placeLabel(place)];
	const next = published ? ['already published']
		: start_unconfirmed ? [uploadInstead(release_mbid ? 'this edition' : 'any album with this song')] : [];
	return [...parts, ...next].join(' · ');
}

export type RequestTone = 'queued' | 'progress' | 'available' | 'declined' | 'failed';

const FULFILMENT_TONES: Record<RequestFulfilment['state'], RequestTone> = {
	queued: 'queued', matching: 'progress', needs_review: 'progress', fetching: 'progress', pulling: 'progress',
	ingesting: 'progress', failed: 'failed', playable: 'available'
};
const PROGRESS_TONES: Record<RequestProgress, RequestTone> = { queued: 'queued', fetching: 'progress', ready: 'available', incomplete: 'queued', not_found: 'failed' };
const STATUS_TONES: Record<TrackRequestStatus, RequestTone> = { open: 'queued', fulfilled: 'available', declined: 'declined' };

export function requestChip(row: Pick<TrackRequest, 'fulfilment' | 'playable' | 'progress' | 'status'>): { label: string; tone: RequestTone } {
	if (row.fulfilment?.state === 'failed' && row.fulfilment.reason === 'not_on_source') return { label: 'Not available yet', tone: 'queued' };
	if (row.fulfilment) return { label: TRACK_REQUEST_FULFILMENT_LABELS[row.fulfilment.state], tone: FULFILMENT_TONES[row.fulfilment.state] };
	if (row.progress === 'incomplete' && !row.playable) return { label: 'Not available yet', tone: 'queued' };
	if (row.progress) return { label: TRACK_REQUEST_PROGRESS_LABELS[row.progress], tone: PROGRESS_TONES[row.progress] };
	return { label: TRACK_REQUEST_STATUS_LABELS[row.status], tone: STATUS_TONES[row.status] };
}

export const requestArt = (kind: 'release' | 'recording', mbid: string) =>
	kind === 'release' ? artUrl('release', mbid, 250) : null;

/** The album page shows the requested release, or the edition that plays most when that one has no track list. */
export const requestAlbumHref = (row: Pick<TrackRequest, 'kind' | 'mbid' | 'fulfilment' | 'playable' | 'progress' | 'status'>) =>
	row.kind === 'release' && (row.playable || requestChip(row).tone === 'available') ? `/album/${row.mbid}` : null;

export function formatTrackDuration(ms: number | null): string {
	if (ms === null || !Number.isFinite(ms) || ms < 0) return '';
	const total = Math.round(ms / 1000);
	const hours = Math.floor(total / 3600);
	const minutes = Math.floor((total % 3600) / 60);
	const seconds = String(total % 60).padStart(2, '0');
	return hours > 0 ? `${hours}:${String(minutes).padStart(2, '0')}:${seconds}` : `${minutes}:${seconds}`;
}
