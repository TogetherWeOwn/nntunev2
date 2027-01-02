import type { AdminTrackRequest, ApiClient } from './client.js';
import { ApiError } from './errors.js';
import type { Audio, Comment } from '#lib/admin-albums/flac.js';
import { placeLabel } from '#lib/trackRequests.js';

/** The API refuses a larger track body, so the page refuses it before uploading. */
export const MAX_TRACK_BYTES = 64 * 1024 * 1024;

export type AlbumPosition = { disc: number; track: number };
export type HeldTrack = AlbumPosition & { release: string; state: 'held' };
export type AlbumRequest = { id: string; title: string };
/** A position whose recorded original decodes to the same samples as a file. It names a candidate; it proves nothing. */
export type Nominated = AlbumPosition & { release: string };
/** `original` says whether an original is recorded there, without which nothing can be published at it. */
// An older Worker lists no barcode or ISRCs; those claims then go uncompared.
export type ListedTrack = AlbumPosition & { title: string; recording: string; length_ms: number | null; original: boolean; isrcs?: string[] };
export type ListedRelease = { release: string; title: string; artist: string | null; year: number | null; barcode?: string | null; tracks: ListedTrack[] };
/** For each file sent, the positions its audio may be; and every release they are on or the owner named. */
export type Identified = { files: Nominated[][]; releases: ListedRelease[] };
/** One file the owner chose: its name, its comments (null when they don't read whole) and the positions its audio may be. */
export type AlbumFile = { name: string; comments: Comment[] | null; nominated: Nominated[] };
/**
 * Manually reopened requests stay open until an owner resolves them. Older Workers may omit
 * `reopened`, so `open` alone cannot distinguish them from requests awaiting fulfilment.
 */
export type PublishedAlbum = { release: string; tracks: number; fulfilled: AlbumRequest[]; open: AlbumRequest[]; reopened?: AlbumRequest[] };

export const isReleaseId = (value: unknown): value is string =>
	typeof value === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(value);

const record = (value: unknown): Record<string, unknown> | undefined =>
	value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
const count = (value: unknown): value is number => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
const isPosition = (value: unknown): value is AlbumPosition => {
	const row = record(value);
	return count(row?.disc) && count(row.track);
};

export function readHeldTrack(value: unknown, release: string, at: AlbumPosition): HeldTrack | undefined {
	const row = record(value);
	if (row?.release === release && row.disc === at.disc && row.track === at.track && row.state === 'held') {
		return { release, disc: row.disc, track: row.track, state: 'held' };
	}
}

const requests = (value: unknown): AlbumRequest[] | undefined => {
	if (!Array.isArray(value)) return;
	const read = value.map((item) => {
		const row = record(item);
		if (typeof row?.id === 'string' && typeof row.title === 'string' && row.title) return { id: row.id, title: row.title };
	});
	if (read.every((item) => item !== undefined)) return read;
};

export function readPublishedAlbum(value: unknown, release: string): PublishedAlbum | undefined {
	const row = record(value);
	const [fulfilled, open] = [requests(row?.fulfilled), requests(row?.open)];
	if (row?.release !== release || !count(row.tracks) || !fulfilled || !open) return;
	if (row.reopened === undefined) return { release, tracks: row.tracks, fulfilled, open };
	const reopened = requests(row.reopened);
	if (reopened) return { release, tracks: row.tracks, fulfilled, open, reopened };
}

const nominated = (value: unknown): value is Nominated => isPosition(value) && isReleaseId(record(value)?.release);
const listedTrack = (value: unknown): value is ListedTrack => {
	const row = record(value);
	return !!row && isPosition(value) && typeof row.title === 'string' && isReleaseId(row.recording) &&
		(row.length_ms === null || count(row.length_ms)) && typeof row.original === 'boolean' &&
		(row.isrcs === undefined || (Array.isArray(row.isrcs) && row.isrcs.every((isrc) => typeof isrc === 'string')));
};
const listedRelease = (value: unknown): value is ListedRelease => {
	const row = record(value);
	return !!row && isReleaseId(row.release) && typeof row.title === 'string' && (row.artist === null || typeof row.artist === 'string') &&
		(row.year === null || count(row.year)) && (row.barcode == null || typeof row.barcode === 'string') &&
		Array.isArray(row.tracks) && row.tracks.every(listedTrack);
};

export function readIdentified(value: unknown, sent: number): Identified | undefined {
	const row = record(value);
	const [files, releases] = [row?.files, row?.releases];
	const filesOk = Array.isArray(files) && files.length === sent && files.every((at) => Array.isArray(at) && at.every(nominated));
	if (filesOk && Array.isArray(releases) && releases.every(listedRelease)) return { files, releases };
}

const positions = (value: unknown): AlbumPosition[] | undefined =>
	Array.isArray(value) && value.every(isPosition) ? value.map(({ disc, track }) => ({ disc, track })) : undefined;

/** The positions a 409 `incomplete` reply says are empty or hold other audio, or undefined for any other reply. */
export function readGaps(body: unknown): { missing: AlbumPosition[]; unproven: AlbumPosition[] } | undefined {
	const row = record(body);
	const [missing, unproven] = [positions(row?.missing), positions(row?.unproven ?? [])];
	if (row?.reason === 'incomplete' && missing && unproven && missing.length + unproven.length) return { missing, unproven };
}

/** Why the API refused one file. Nothing is stored for a refused file. */
const REFUSED: Record<string, string> = {
	not_on_release: 'This position is not on this release.',
	unknown_release: 'MusicBrainz has no tracklist for this release.',
	no_reference: 'No original is recorded for this position yet, so its files can’t be checked. Pin its master in the reference plan; the next run records it.',
	not_the_reference: 'This file’s audio is not the original for its position.',
	unverified_audio: 'This file’s audio could not be checked against the original.',
	title_mismatch: 'This file’s title doesn’t match its position.',
	length_mismatch: 'This file’s length doesn’t match its position.',
	position_taken: 'This position already plays another file, which is kept.',
	imports_paused: 'Album uploads are paused. Try again later.',
	fulfilment_imports_not_ready: 'Album uploads are not ready yet. Try again later.',
	fulfilment_invalid_flac: 'This file is damaged or not a valid FLAC.',
	fulfilment_audio_unproven: 'This file is damaged or not a valid FLAC.',
	fulfilment_fingerprint_unavailable: 'This file’s audio is too short or too low to check.'
};

const UNREADABLE_TAGS = 'This file’s tags can’t be read, so it can’t be published as it is. Keep this file unchanged: a tag '
	+ 'editor can drop details it can’t read. Repair or remove the tags on a copy, then choose the copy.';

function refusal(cause: ApiError): string | undefined {
	const body = record(cause.body);
	const other = body?.other;
	if (body?.reason === 'audio_of_another_position' && isPosition(other)) {
		return `This file’s audio is disc ${other.disc} track ${other.track} of this release.`;
	}
	return typeof body?.reason === 'string' ? REFUSED[body.reason] : undefined;
}

/**
 * What this page found of a file's audio at the position it is sent to: that position's recorded original, or the
 * refusal its audio would get. The API refuses unreadable tags before it decodes any audio, so only the page can say.
 */
export type HeardAt = 'original' | 'not_the_reference' | 'no_reference' | 'fulfilment_invalid_flac';

type Failure = { message: string; lost: boolean };

/** The owner can't go on until they regain access. A sign-in that is only too old is not renewed by a refresh. */
function lostAccess(cause: unknown): Failure | undefined {
	if (!(cause instanceof ApiError) || ![401, 403, 404].includes(cause.status)) return;
	return { lost: true, message: cause.code === 'reauth_required' ? 'Sign out and sign in again, then reopen this page to upload.'
		: 'Access was lost. Refresh this page to check access again.' };
}

/**
 * `lost` means the owner no longer has access, so the remaining uploads should stop. A file refused for its tags is
 * told to fix them only when its audio is the original; otherwise new tags won't save it, and `heard` says why.
 */
export function trackFailure(cause: unknown, heard: HeardAt): Failure {
	const lost = lostAccess(cause);
	if (lost) return lost;
	const status = cause instanceof ApiError ? cause.status : 0;
	let message = 'Upload could not be confirmed. Publish again; held tracks are kept.';
	if (status === 400) message = 'This file could not be read as FLAC.';
	else if (status === 413) message = 'This track is too large to upload.';
	else if (status === 409 && cause instanceof ApiError) {
		const tags = record(cause.body)?.tags === 'unreadable';
		message = (!tags ? refusal(cause) : heard === 'original' ? UNREADABLE_TAGS : REFUSED[heard]) ?? message;
	}
	return { message, lost: false };
}

export function identifyFailure(cause: unknown): Failure {
	const lost = lostAccess(cause);
	if (lost) return lost;
	const status = cause instanceof ApiError ? cause.status : 0;
	const refused = status === 409 && cause instanceof ApiError ? refusal(cause) : undefined;
	return { message: refused ?? 'The files could not be matched. Try again.', lost: false };
}

const MISSING_SHOWN = 20;

export function completeFailure(cause: unknown): Failure {
	const lost = lostAccess(cause);
	if (lost) return lost;
	const status = cause instanceof ApiError ? cause.status : 0;
	const gaps = status === 409 && cause instanceof ApiError ? readGaps(cause.body) : undefined;
	if (gaps) {
		const list = (label: string, at: AlbumPosition[]) => {
			const shown = at.slice(0, MISSING_SHOWN).map(({ disc, track }) => `disc ${disc} track ${track}`).join(', ');
			return at.length ? ` ${label}: ${shown}${at.length > MISSING_SHOWN ? `, and ${at.length - MISSING_SHOWN} more` : ''}.` : '';
		};
		const found = list('Missing', gaps.missing) + list('Not the original', gaps.unproven);
		return { message: `The album is incomplete.${found} Nothing was published.`, lost: false };
	}
	const refused = status === 409 && cause instanceof ApiError ? refusal(cause) : undefined;
	return { message: refused ?? 'The album could not be published. Try again.', lost: false };
}

export function publishedMessage({ tracks, fulfilled, open, reopened }: PublishedAlbum): string {
	const titles = (list: AlbumRequest[]) => list.map(({ title }) => title).join(', ');
	const parts = [`The album is playable: ${tracks} ${tracks === 1 ? 'track' : 'tracks'}.`];
	if (fulfilled.length) parts.push(`Fulfilled: ${titles(fulfilled)}.`);
	// Without `reopened`, any open request may be one reopened by hand, which no rule serves, so nothing is promised.
	const waiting = open.filter(({ id }) => !reopened?.some((request) => request.id === id));
	if (waiting.length) {
		const promise = reopened ? ' A request closes on its own once every edition its members chose is published and member requests are on.' : '';
		parts.push(`Still open: ${titles(waiting)}.${promise}`);
	}
	if (reopened?.length) {
		parts.push(`Reopened, so left open: ${titles(reopened)}. Fulfil or decline ${reopened.length === 1 ? 'it' : 'them'} in the request queue.`);
	}
	if (!fulfilled.length && !open.length && !reopened?.length) parts.push('No request is waiting for it.');
	return parts.join(' ');
}

const invalid = () => new ApiError(200, 'request_failed', 'Invalid album response', null, false);

export async function identifyAlbum(api: ApiClient, files: Audio[], releases: string[], signal: AbortSignal): Promise<Identified> {
	const identified = readIdentified(await api.identifyAlbum({ files, releases }, signal), files.length);
	if (!identified) throw invalid();
	return identified;
}

export async function uploadTrack(api: ApiClient, release: string, at: AlbumPosition, file: Blob, signal: AbortSignal): Promise<HeldTrack> {
	if (!isReleaseId(release)) throw new TypeError('Invalid release MBID');
	const held = readHeldTrack(await api.putAlbumTrack(release, at, file, signal), release, at);
	if (!held) throw invalid();
	return held;
}

export async function completeAlbum(api: ApiClient, release: string, signal: AbortSignal): Promise<PublishedAlbum> {
	if (!isReleaseId(release)) throw new TypeError('Invalid release MBID');
	const published = readPublishedAlbum(await api.completeAlbum(release, signal), release);
	if (!published) throw invalid();
	return published;
}

export const atKey = ({ disc, track }: AlbumPosition) => `${disc}-${track}`;

/** How many of an edition's positions the files fill, each file and position counted once, so copies add nothing. */
function filled(files: Nominated[][], release: string): number {
	const taken = new Set<string>();
	for (const at of files) {
		const free = at.find((n) => n.release === release && !taken.has(atKey(n)));
		if (free) taken.add(atKey(free));
	}
	return taken.size;
}

/**
 * Rank editions by filled positions. The requested edition breaks a tie and can show missing tracks
 * even with no matches. Tags alone cannot select an edition.
 */
export function rankEditions(identified: Identified, preferred?: string) {
	const ranked = identified.releases
		.map((release) => ({ release, matched: filled(identified.files, release.release) }))
		.sort((a, b) => b.matched - a.matched);
	const best = ranked[0]?.matched ?? 0;
	const top = ranked.filter(({ matched }) => matched === best);
	const pick = best > 0 && top.length === 1 ? top[0] : top.find(({ release }) => release.release === preferred);
	return { ranked, chosen: pick?.release.release, ambiguous: best > 0 && top.length > 1 };
}

/** Who selected the edition on screen: the files' audio, the request among editions the files fill equally, or the owner. */
export type Selected = 'files' | 'request' | 'owner';

/**
 * Explain the current selection and readiness to publish as the owner changes files or editions.
 */
export function albumGuidance(view: { heard: boolean; matched: boolean; selected?: Selected; blockers: number; skipped: number }): string {
	const why = !view.heard ? 'None of these files is complete FLAC audio of 64 MiB or less, so none can be matched.'
		: !view.matched ? `No recorded original matches these files${view.selected ? '.' : ', so they can’t be published.'}`
		: view.selected === 'request' ? 'These files match more than one edition equally, so the one the request names is selected.'
		: view.selected ? '' : 'These files match more than one edition equally. Choose the one you have.';
	const next = !view.selected ? '' : view.blockers ? 'Resolve what’s listed below before publishing.' : 'Check the album below, then publish it.';
	const skipped = view.skipped === 1 ? 'One file that isn’t FLAC was skipped.'
		: view.skipped ? `${view.skipped} files that aren’t FLAC were skipped.` : '';
	return [why, next, skipped].filter(Boolean).join(' ');
}

/** Where on this edition the requested song is still to be uploaded. */
export const wantedOn = (release: string, { wanted }: AdminTrackRequest) =>
	wanted.filter((choice) => choice.release_mbid === release && !choice.published).map(({ place }) => placeLabel(place)).join(', ');

/** What publishing this edition would do for the request the owner came from. */
export function requestNote(target: ListedRelease, request: AdminTrackRequest): string {
	if (request.status !== 'open') return 'The request is no longer open, so it isn’t waiting for this album.';
	const reopened = request.reopened ? ['It was reopened by hand, so it stays open until you fulfil or decline it.'] : [];
	if (request.kind === 'release') {
		return [target.release === request.mbid ? 'This is the edition the request names.' : 'This isn’t the edition the request names.', ...reopened].join(' ');
	}
	const lists = (at?: { medium_no: number; track_no: number } | null) => target.tracks.some((t) =>
		t.recording === request.mbid && (!at || (t.disc === at.medium_no && t.track === at.track_no)));
	const here = request.wanted.filter((choice) => choice.release_mbid === target.release);
	const due = wantedOn(target.release, request), moved = here.filter(({ place, published }) => !published && !lists(place));
	const others = request.wanted.some((choice) => choice.release_mbid && choice.release_mbid !== target.release && !choice.published);
	return [
		!lists() ? `This edition doesn’t have the requested track${here.length ? ', though a member chose it here' : ''}.`
			: due ? `The requested track is still wanted on this edition: ${due}.`
			: here.length ? 'What members chose on this edition is already published.'
			: request.wanted.some((choice) => !choice.release_mbid) ? 'This edition has the requested track. Nobody waiting chose it, but a member who chose no edition will get the track from it.'
			: `This edition has the requested track, but ${request.wanted.length ? 'everyone waiting chose another edition' : 'nobody is waiting for it'}.`,
		...(lists() && moved.length ? [`The track isn’t at ${moved.map(({ place }) => placeLabel(place)).join(' or ')} there now, so publishing it can’t complete that choice.`] : []),
		...(others ? ['The request stays open until the other editions listed above are published too.'] : []),
		...reopened
	].join(' ');
}

/**
 * Place each file once by audio. Tags break ties between possible positions. Prefer copies with
 * readable metadata because the API may reject a damaged copy of the same audio.
 */
export function assignFiles(files: AlbumFile[], release: ListedRelease): Record<string, number> {
	const chosen: Record<string, number> = {};
	const damaged = (index: number) => (files[index].comments ? 0 : 1);
	for (const index of files.map((_, i) => i).sort((a, b) => damaged(a) - damaged(b))) {
		const here = files[index].nominated.filter((n) => n.release === release.release);
		const tagged = here.find((at) => atKey(at) === taggedAt(files[index].comments));
		const free = [tagged, ...here].find((at) => at && chosen[atKey(at)] === undefined);
		if (free) chosen[atKey(free)] = index;
	}
	return chosen;
}

// ---- What a file's tags claim, read as C's exact proof reads them (revision 4) -------------------------------

/** Each claim a file's tags can make, and the comment names that carry it. */
const CLAIMS = {
	release_id: ['MUSICBRAINZ_ALBUMID'], barcode: ['BARCODE', 'UPC', 'EAN'], album: ['ALBUM'], disc: ['DISCNUMBER'],
	track: ['TRACKNUMBER'], recording_id: ['MUSICBRAINZ_TRACKID'], track_id: ['MUSICBRAINZ_RELEASETRACKID'], isrc: ['ISRC'],
	title: ['TITLE'], artist: ['ARTIST']
} as const;
export type Claim = keyof typeof CLAIMS;
/** A claimed value fits the position, names something else, names nothing the listing can compare, or doesn't read as that claim. */
export type Verdict = 'agrees' | 'conflicts' | 'unverified' | 'unreadable';
/** One claimed value as the file writes it (`name` is the comment name, an alias included) and its verdict. */
export type ClaimValue = { name: string; value: string; claim: Claim; verdict: Verdict };

const claimOf = (name: string) => (Object.keys(CLAIMS) as Claim[]).find((claim) => (CLAIMS[claim] as readonly string[]).includes(name));
// Whitespace as the proof's Python strips and splits it.
const SPACE = '\t-\r\x1c-\x20\x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000';
const EDGES = new RegExp(`^[${SPACE}]+|[${SPACE}]+$`, 'g');
const RUNS = new RegExp(`[${SPACE}]+`);
const POSITION = /^([0-9]+)[ \t\n\r\f\v]*(?:\/[ \t\n\r\f\v]*[0-9]+)?$/;
const MBID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const ascii = (value: string) => /^[\x00-\x7f]*$/.test(value);
const text = (value: string) => value.toLowerCase().split(RUNS).filter(Boolean).join(' ');

/** One claimed value in a form that compares, or null when it doesn't read as that claim. Positions stay digit strings. */
function readClaim(claim: Claim, value: string): string | null {
	switch (claim) {
		case 'disc': case 'track': {
			const digits = POSITION.exec(value)?.[1];
			return digits === undefined ? null : digits.replace(/^0+/, '') || '0';
		}
		case 'barcode': return /^(?:[0-9]{8}|[0-9]{12,14})$/.test(value) ? value.padStart(14, '0') : null;
		case 'release_id': case 'recording_id': case 'track_id':
			return ascii(value) && MBID.test(value.toLowerCase()) ? value.toLowerCase() : null;
		case 'isrc': {
			const code = value.replaceAll('-', '').toUpperCase();
			return ascii(value) && /^[A-Z]{2}[A-Z0-9]{3}[0-9]{7}$/.test(code) ? code : null;
		}
		default: return text(value);
	}
}

/** A claim's values in the file's order, each read as that claim or null; empty values make no claim. */
function readValues(comments: Comment[] | null, claim: Claim): (string | null)[] {
	return (comments ?? []).flatMap(([name, raw]) => {
		const value = raw.replace(EDGES, '');
		return value && claimOf(name) === claim ? [readClaim(claim, value)] : [];
	});
}

/** The release IDs a file's tags name and that read, to list for the owner. They never choose an edition. */
export const taggedReleases = (comments: Comment[] | null) => readValues(comments, 'release_id').filter((id) => id !== null);

/** The one position a file's tags name, as `atKey`, when every disc and track value reads and they agree; disc 1 when none is given. */
function taggedAt(comments: Comment[] | null): string | undefined {
	const [discs, tracks] = [new Set(readValues(comments, 'disc')), new Set(readValues(comments, 'track'))];
	if (discs.has(null) || tracks.has(null) || discs.size > 1 || tracks.size !== 1) return;
	return `${[...discs][0] ?? '1'}-${[...tracks][0]}`;
}

/**
 * Keep every nonempty claim in file order. Unreadable tags give null. Only a listed alternative
 * proves a conflict. Claims without a comparison, including release-track IDs, stay unverified.
 */
export function judgeClaims(comments: Comment[] | null, release: ListedRelease, track: ListedTrack, listed: ListedRelease[]): ClaimValue[] | null {
	if (!comments) return null;
	const others = listed.filter((r) => r.release !== release.release);
	const known = (agrees: boolean, conflicts: boolean): Verdict => agrees ? 'agrees' : conflicts ? 'conflicts' : 'unverified';
	const judge = (claim: Claim, v: string): Verdict => {
		switch (claim) {
			case 'disc': return known(v === String(track.disc), true);
			case 'track': return known(v === String(track.track), true);
			case 'release_id': return known(v === release.release, true);
			case 'recording_id': return known(v === track.recording.toLowerCase(), true);
			case 'track_id': return 'unverified';
			case 'album': return known(v === text(release.title), others.some((r) => text(r.title) === v));
			case 'artist': return known(v === text(release.artist ?? ''), others.some((r) => text(r.artist ?? '') === v));
			case 'barcode': {
				const barcode = (r: ListedRelease) => r.barcode && readClaim('barcode', r.barcode);
				return known(!!release.barcode && barcode(release) === v, !!release.barcode || others.some((r) => barcode(r) === v));
			}
			case 'title': case 'isrc': {
				const names = (t: ListedTrack) => (claim === 'title' ? [text(t.title)] : (t.isrcs ?? []).map((isrc) => readClaim('isrc', isrc)));
				const named = listed.flatMap((r) => r.tracks).filter((t) => names(t).includes(v)).map((t) => t.recording);
				return known(named.includes(track.recording), named.length > 0);
			}
		}
	};
	return comments.flatMap(([name, raw]) => {
		const [value, claim] = [raw.replace(EDGES, ''), claimOf(name)];
		if (!value || !claim) return [];
		const v = readClaim(claim, value);
		return [{ name, value, claim, verdict: v === null ? 'unreadable' : judge(claim, v) }];
	});
}

/** What the owner is told about a file's tags at its position: '' when every claim is absent or agrees. */
export function claimDoubt(judged: ClaimValue[] | null): string {
	if (!judged) return 'None of its tags can be read.';
	const shown = (verdict: Verdict) => judged.filter((j) => j.verdict === verdict)
		.map(({ name, value }) => `${name}=${value.length > 40 ? `${value.slice(0, 12)}… (${value.length} characters)` : value}`).join(', ');
	const [conflicts, unreadable, unverified] = [shown('conflicts'), shown('unreadable'), shown('unverified')];
	return [conflicts && `Its tags say otherwise: ${conflicts}.`, unreadable && `Its tags can’t be read: ${unreadable}.`,
		unverified && `NNTune has nothing to check these against: ${unverified}.`].filter(Boolean).join(' ');
}
