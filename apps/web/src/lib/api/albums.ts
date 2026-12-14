import type { ApiClient } from './client.js';
import { ApiError } from './errors.js';

/** The API refuses a larger track body, so the page refuses it before uploading. */
export const MAX_TRACK_BYTES = 64 * 1024 * 1024;

export type AlbumPosition = { disc: number; track: number };
export type HeldTrack = AlbumPosition & { release: string; state: 'held' };
export type PublishedAlbum = { release: string; tracks: number; completed: string[] };

export const isReleaseId = (value: unknown): value is string =>
	typeof value === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(value);

const record = (value: unknown): Record<string, unknown> | undefined =>
	value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
const count = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
const isPosition = (value: unknown): value is AlbumPosition => {
	const row = record(value);
	return count(row?.disc) && count(row.track);
};

export function readHeldTrack(value: unknown, release: string): HeldTrack | undefined {
	const row = record(value);
	if (row?.release === release && count(row.disc) && count(row.track) && row.state === 'held') {
		return { release, disc: row.disc, track: row.track, state: 'held' };
	}
}

export function readPublishedAlbum(value: unknown, release: string): PublishedAlbum | undefined {
	const row = record(value);
	const { completed } = row ?? {};
	if (row?.release === release && count(row.tracks) && Array.isArray(completed) &&
		completed.every((id) => typeof id === 'string' && /^[A-Za-z0-9_-]{1,64}$/.test(id))) {
		return { release, tracks: row.tracks, completed };
	}
}

/** The positions a 409 `incomplete` reply says are missing, or undefined for any other reply. */
export function readMissing(body: unknown): AlbumPosition[] | undefined {
	const row = record(body);
	if (row?.reason === 'incomplete' && Array.isArray(row.missing) && row.missing.every(isPosition)) {
		return row.missing.map(({ disc, track }) => ({ disc, track }));
	}
}

const conflictReason = (cause: ApiError) => record(cause.body)?.reason;

/** `lost` means the owner no longer has access, so the remaining uploads should stop. */
export function trackFailure(cause: unknown): { message: string; lost: boolean } {
	const status = cause instanceof ApiError ? cause.status : 0;
	if ([401, 403, 404].includes(status)) {
		return { message: 'Access was lost. Refresh this page to check access again.', lost: true };
	}
	let message = 'Upload could not be confirmed. Upload the album again; finished tracks are skipped.';
	if (status === 400) message = 'Not a tagged FLAC file, or it changed during upload.';
	else if (status === 413) message = 'This track is too large to upload.';
	else if (status === 409 && cause instanceof ApiError) {
		const reason = conflictReason(cause);
		if (reason === 'wrong_edition') message = 'This file is tagged for a different edition.';
		else if (reason === 'not_on_release') message = 'This file’s position or recording is not on this release.';
		else if (reason === 'unknown_release') message = 'MusicBrainz has no tracklist for this release ID.';
	}
	return { message, lost: false };
}

const MISSING_SHOWN = 20;

export function completeFailure(cause: unknown): { message: string; lost: boolean } {
	const status = cause instanceof ApiError ? cause.status : 0;
	if ([401, 403, 404].includes(status)) {
		return { message: 'Access was lost. Refresh this page to check access again.', lost: true };
	}
	if (status === 409 && cause instanceof ApiError && conflictReason(cause) === 'unknown_release') {
		return { message: 'MusicBrainz has no tracklist for this release ID.', lost: false };
	}
	const missing = status === 409 && cause instanceof ApiError ? readMissing(cause.body) : undefined;
	if (missing) {
		const shown = missing.slice(0, MISSING_SHOWN).map(({ disc, track }) => `disc ${disc} track ${track}`).join(', ');
		const more = missing.length > MISSING_SHOWN ? `, and ${missing.length - MISSING_SHOWN} more` : '';
		return { message: `The album is incomplete. Missing: ${shown}${more}. Nothing was published.`, lost: false };
	}
	return { message: 'The album could not be published. Try again.', lost: false };
}

export function publishedMessage({ tracks, completed }: PublishedAlbum): string {
	return `Album published: ${tracks} ${tracks === 1 ? 'track' : 'tracks'}. ${completed.length
		? `Completed requests: ${completed.join(', ')}`
		: 'No request was waiting for this album.'}`;
}

const invalid = () => new ApiError(200, 'request_failed', 'Invalid album response', null, false);

export async function uploadTrack(api: ApiClient, release: string, file: Blob, signal: AbortSignal): Promise<HeldTrack> {
	if (!isReleaseId(release)) throw new TypeError('Invalid release MBID');
	const held = readHeldTrack(await api.putAlbumTrack(release, file, signal), release);
	if (!held) throw invalid();
	return held;
}

export async function completeAlbum(api: ApiClient, release: string, signal: AbortSignal): Promise<PublishedAlbum> {
	if (!isReleaseId(release)) throw new TypeError('Invalid release MBID');
	const published = readPublishedAlbum(await api.completeAlbum(release, signal), release);
	if (!published) throw invalid();
	return published;
}
