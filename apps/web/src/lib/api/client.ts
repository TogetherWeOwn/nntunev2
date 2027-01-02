import { noteProtectedPlayer } from '../player/protected/capability.js';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import {
	actingListener, AUTH_GENERATION_KEY, captureAuthFence, currentListener, endSessions, heldAccountSession, KEEPS_UNSENT, PAGE, runAuthMutation, SESSION_BINDING_HEADER,
	signingIn, signInMarks, signInSettled, storageOwner, validSessionBinding, type AccountSession, type Listener, type observeAccountSession
} from '../auth-fence.js';
import type { PaywallModel } from '../billing/planLimit.js';
import { parseApiBaseUrl } from '../security/headers.js';
import { isJsonBodyTooLarge, readCappedJson } from './cappedJson.js';
import { ApiError, parseErrorBody, responseReference } from './errors.js';
import { isMemberInviteCode } from './invites.js';
import { showRequestReference } from '#lib/shell/toasts.js';
import type { SolveChallenge } from '../turnstile.js';

export { ApiError } from './errors.js';
export { isMemberInviteCode } from './invites.js';

export type FetchFn = typeof fetch;

export type ProtectedStartReply = { serverPub: string; protocol: number };

export const protectedPlayerFlag = (data: unknown): boolean =>
	typeof data === 'object' && data !== null && 'protected_player' in data && data.protected_player === true;

export function protectedStartReply(data: unknown): ProtectedStartReply | undefined {
	if (typeof data !== 'object' || data === null || !('serverPub' in data) || !('protocol' in data)) return;
	const { serverPub, protocol } = data;
	return typeof protocol === 'number' && typeof serverPub === 'string' && /^04[0-9a-f]{128}$/.test(serverPub) ? { serverPub, protocol } : undefined;
}

export type PlayPiece =
	| { kind: 'piece'; bytes: ArrayBuffer }
	| { kind: 'budget'; retryAfterSeconds: number | null }
	| { kind: 'superseded' }
	| { kind: 'not_found' };

export interface ApiClientOptions {
	baseUrl: string;
	fetchFn?: FetchFn;
	signal?: AbortSignal;
	session?: { owner: AccountSession; binding?: string };
	solveChallenge?: SolveChallenge;
}

const widgetChallenge: SolveChallenge = (siteKey, action) =>
	import('../turnstile.js').then(({ solveChallenge }) => solveChallenge(siteKey, action));

const pageHidden = () => typeof document !== 'undefined' && document.visibilityState === 'hidden';

const PRESOLVE_BEFORE_END_MS = 90_000;

/** A solved play-start token stays usable for 300 s; drop it a little early. */
const CHALLENGE_TOKEN_MS = 240_000;

export const PROVIDER_AUTH_EXPIRED_CODE = 'provider_auth_expired';

export const INDEXER_AUTH_EXPIRED_CODE = 'indexer_auth_expired';

export const API_REQUEST_TIMEOUT_MS = 30_000;
/** One album track is up to 64 MiB, so its upload gets more than an ordinary call. */
const ALBUM_TRACK_TIMEOUT_MS = 10 * 60_000;

export interface MagicLinkResult {
	ok: true;
	email?: string;
	return_path?: string;
}

interface RegisterFinishResponse extends MagicLinkResult {
	private_listening?: true;
}

export interface RegisterStartResponse {
	challenge: string;
	user_id: string;
	rp_id: string;
}

export interface LoginStartResponse {
	challenge: string;
	allow_credentials: unknown[];
	rp_id: string;
}

function passkeyStartShapeFailure(status: number): ApiError {
	const parsed = parseErrorBody(null, status);
	return new ApiError(status, 'request_failed', parsed.message, null, false);
}

export function isNonEmptyString(value: unknown): value is string {
	return typeof value === 'string' && value.length > 0;
}

function validateRegisterStart(data: unknown, status: number): RegisterStartResponse {
	if (typeof data !== 'object' || data === null || Array.isArray(data)) {
		throw passkeyStartShapeFailure(status);
	}
	const record = data as Record<string, unknown>;
	if (
		!isNonEmptyString(record.challenge) ||
		!isNonEmptyString(record.user_id) ||
		!isNonEmptyString(record.rp_id)
	) {
		throw passkeyStartShapeFailure(status);
	}
	return {
		challenge: record.challenge,
		user_id: record.user_id,
		rp_id: record.rp_id
	};
}

function validateLoginStart(data: unknown, status: number): LoginStartResponse {
	if (typeof data !== 'object' || data === null || Array.isArray(data)) {
		throw passkeyStartShapeFailure(status);
	}
	const record = data as Record<string, unknown>;
	if (!isNonEmptyString(record.challenge) || !isNonEmptyString(record.rp_id)) {
		throw passkeyStartShapeFailure(status);
	}
	return {
		challenge: record.challenge,
		allow_credentials: Array.isArray(record.allow_credentials)
			? record.allow_credentials
			: [],
		rp_id: record.rp_id
	};
}

export interface RegisterFinishInput {
	challenge: string;
	credentialId: string;
	attestationObject: string;
	clientDataJson: string;
	magicToken: string;
	inviteCode?: string;
}

export interface LoginFinishInput {
	challenge: string;
	credentialId: string;
	authenticatorData: string;
	clientDataJson: string;
	signature: string;
}

export function toRegisterFinishBody(input: RegisterFinishInput): Record<string, string> {
	return {
		challenge: input.challenge,
		credential_id: input.credentialId,
		attestation_object: input.attestationObject,
		client_data_json: input.clientDataJson,
		magic_token: input.magicToken,
		...(input.inviteCode !== undefined && input.inviteCode.length > 0
			? { invite_code: input.inviteCode }
			: {})
	};
}

export function toLoginFinishBody(input: LoginFinishInput): Record<string, string> {
	return {
		challenge: input.challenge,
		credential_id: input.credentialId,
		authenticator_data: input.authenticatorData,
		client_data_json: input.clientDataJson,
		signature: input.signature
	};
}

export interface CredentialsMintInput {
	label?: string;
	scopes: string[];
	ttlSecs: number;
}

export function toCredentialsMintBody(input: CredentialsMintInput): Record<string, unknown> {
	return {
		...(input.label !== undefined ? { label: input.label } : {}),
		scopes: input.scopes,
		ttl_secs: input.ttlSecs
	};
}

export interface MintedCredential {
	id: string;
	secret: string;
	key_prefix: string;
	scopes: string[];
	expires_at: number;
}

export interface ListedCredential {
	id: string;
	label: string;
	key_prefix: string;
	scopes: string[];
	created_at: number;
	expires_at: number;
	revoked_at: number | null;
	last_used_at: number | null;
}

export interface CredentialsList {
	credentials: ListedCredential[];
}

export type InviteWindowSchedule = { starts_at: number; ends_at: number; note: string | null };
export type InviteWindow = InviteWindowSchedule & { id: number };
export const INVITE_WINDOW_LIMIT = 200;
const INVITE_WINDOWS = '/v1/admin/invite-windows';
const isEpoch = (value: unknown): value is number =>
	typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 && value <= 8_640_000_000_000;
function isInviteWindow(value: unknown): value is InviteWindow {
	const row = value as Partial<InviteWindow> | null;
	return typeof row?.id === 'number' && Number.isSafeInteger(row.id) && row.id > 0 &&
		isEpoch(row.starts_at) && isEpoch(row.ends_at) && row.ends_at >= row.starts_at &&
		(row.note === null || typeof row.note === 'string');
}
const invalidInviteWindows = (status: number) =>
	new ApiError(status, 'request_failed', 'Invalid invite window response', null, false);

export const ADMIN_INVITE_LIMIT = 200;
export const ADMIN_INVITE_BATCH_MAX = 50;
export const INVITE_STATUSES = ['active', 'expired', 'redeemed', 'revoked'] as const;
type InviteStatus = (typeof INVITE_STATUSES)[number];
export type AdminInvite = { id: number; status: InviteStatus; issued_by: string | null; expires_at: number };
export type AdminInviteFilter = { status: InviteStatus } | { issuer: string } | null;
const ADMIN_INVITES = '/v1/admin/invites';
const invalidAdminInvites = (status: number) => new ApiError(status, 'request_failed', 'Invalid invite ledger response');
const isInviteId = (id: unknown): id is number => typeof id === 'number' && Number.isSafeInteger(id) && id > 0;
export const isInviteIssuerId = (id: unknown): id is string => typeof id === 'string' && /^[A-Za-z0-9_-]{22}$/.test(id);
function isAdminInvite(value: unknown): value is AdminInvite {
	const row = value as Partial<AdminInvite> | null;
	return row != null && isInviteId(row.id) && row.status !== undefined && INVITE_STATUSES.includes(row.status) &&
		(row.issued_by === null || isInviteIssuerId(row.issued_by)) && isEpoch(row.expires_at);
}

export type AdminInviteTreePage = {
	user_id: string;
	inviter_id: string | null;
	invitee_ids: string[];
	next_cursor: string | null;
};
export const isInviteTreeUserId = (id: unknown): id is string =>
	typeof id === 'string' && id.length > 0 && id.length <= 128 && !/[^A-Za-z0-9_-]/.test(id);
export const isAdminInviteTreeDenial = (status: number) => [401, 403, 404, 409].includes(status);

export const INVITE_POLICY_BOUNDS = {
	invite_member_min_paid_months: [0, 600],
	invite_member_per_window: [0, 10_000],
	invite_default_expiry_days: [1, 30]
} as const;
export type InvitePolicyKey = keyof typeof INVITE_POLICY_BOUNDS;
export type InvitePolicy = Record<InvitePolicyKey, number>;
const ADMIN_SETTINGS = '/v1/admin/settings';
export function isInvitePolicyValue(key: InvitePolicyKey, value: unknown): value is number {
	const [min, max] = INVITE_POLICY_BOUNDS[key];
	return typeof value === 'number' && Number.isInteger(value) && value >= min && value <= max;
}
const invalidAdminSettings = (status: number) =>
	new ApiError(status, 'request_failed', 'Invalid admin settings response');

const MEMBER_INVITES = '/v1/me/invites';
type MemberInviteBounds = Pick<InviteWindowSchedule, 'starts_at' | 'ends_at'>;
type MemberInviteUsage = MemberInviteBounds & { used: number; remaining: number };
export type MemberInviteSummary = {
	paid_seconds: number;
	required_paid_seconds: number;
	entitled: boolean;
	eligible: boolean;
	per_window_limit: number;
	open_window: MemberInviteUsage | null;
	next_window: MemberInviteBounds | null;
};

const isCount = (value: unknown): value is number =>
	typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
function hasInviteBounds(row: Partial<MemberInviteBounds> | null | undefined): row is MemberInviteBounds {
	return row != null && isEpoch(row.starts_at) && isEpoch(row.ends_at) && row.starts_at < row.ends_at;
}
function isMemberInviteSummary(value: unknown): value is MemberInviteSummary {
	const row = value as Partial<MemberInviteSummary> | null | undefined;
	return row != null && isCount(row.paid_seconds) && isCount(row.required_paid_seconds) &&
		typeof row.entitled === 'boolean' && typeof row.eligible === 'boolean' && isCount(row.per_window_limit) &&
		(row.open_window === null || (hasInviteBounds(row.open_window) &&
			isCount(row.open_window.used) && isCount(row.open_window.remaining))) &&
		(row.next_window === null || hasInviteBounds(row.next_window));
}

export type MemberInviteHistory = {
	invites: { id: number; created_at: number; expires_at: number; status: InviteStatus }[];
	next_cursor: string | null;
};

function isMemberInviteHistoryRow(value: unknown): value is MemberInviteHistory['invites'][number] {
	const row = value as Partial<MemberInviteHistory['invites'][number]> | null;
	return row != null && isInviteId(row.id) && isEpoch(row.created_at) && isEpoch(row.expires_at) &&
		row.status !== undefined && INVITE_STATUSES.includes(row.status);
}

export interface IssuedInvite {
	code: string;
	expires_at: number;
}

const ME_TRACK_REQUESTS = '/v1/me/track-requests';
const TRACK_REQUESTS = '/v1/track-requests';
const ADMIN_TRACK_REQUESTS = '/v1/admin/track-requests';
type Place = { medium_no: number; track_no: number };
const ADMIN_ALBUMS = '/v1/admin/albums';
const ADMIN_PLAN_FEATURES = '/v1/admin/plan-features';
const ADMIN_PLANS = '/v1/admin/plans';
const ADMIN_MEMBER_PLAN = '/v1/admin/members/plan';
const ADMIN_MEMBER_PLAN_END = '/v1/admin/members/plan/end';
const ADMIN_TRACK_REQUEST_USAGE = '/v1/admin/track-request-usage';
const ADMIN_API_PLAYBACK = '/v1/admin/api-playback';
const ADMIN_PLAN_STREAMS = '/v1/admin/plan-streams';
export type PlanStreams = { plan_id: string; max_concurrent_streams: number };
export const PLAN_STREAMS_MAX = 63;
export const isPlanStreams = (value: unknown): value is number =>
	typeof value === 'number' && Number.isInteger(value) && value >= 1 && value <= PLAN_STREAMS_MAX;
const invalidPlanStreams = (status: number) => new ApiError(status, 'request_failed', 'Invalid plan streams response');
export type ApiPlaybackHolder = { user_id: string; approved: boolean; last_used_at: number | null; keys: number };
export type ApiPlaybackOverview = {
	switch: boolean; holders: ApiPlaybackHolder[]; approved_total: number; holders_total: number; would_lose_total: number;
};
const isMemberId = (value: unknown): value is string => typeof value === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(value);
const isApiPlaybackHolder = (value: unknown): value is ApiPlaybackHolder => {
	const row = value as Partial<ApiPlaybackHolder> | null;
	return isMemberId(row?.user_id) && typeof row.approved === 'boolean' && isCount(row.keys) &&
		(row.last_used_at === null || isEpoch(row.last_used_at));
};
const ADMIN_RIPPING = '/v1/admin/ripping-suspects';
export type RippingFinding = { pattern: string; detail: string };
export type RippingSuspect = { user_id: string; strong: boolean; plays: number; hours: number; findings: RippingFinding[] };
export type RippingOverview = { enabled: boolean; window_days: number; truncated: boolean; suspects: RippingSuspect[] };
const isRippingFinding = (value: unknown): value is RippingFinding => {
	const row = value as Partial<RippingFinding> | null;
	return typeof row?.pattern === 'string' && /^[a-z_]{1,40}$/.test(row.pattern) && typeof row.detail === 'string' &&
		row.detail.length <= 200;
};
const isRippingSuspect = (value: unknown): value is RippingSuspect => {
	const row = value as Partial<RippingSuspect> | null;
	return isMemberId(row?.user_id) && typeof row.strong === 'boolean' && isCount(row.plays) && isCount(row.hours) &&
		Array.isArray(row.findings) && row.findings.length >= 1 && row.findings.length <= 6 && row.findings.every(isRippingFinding);
};
export const TRACK_REQUEST_STATUSES = ['open', 'fulfilled', 'declined'] as const;
export type TrackRequestStatus = (typeof TRACK_REQUEST_STATUSES)[number];
export const TRACK_REQUEST_KINDS = ['recording', 'release'] as const;
export type TrackRequestKind = (typeof TRACK_REQUEST_KINDS)[number];
export const TRACK_REQUEST_QUOTA_MAX = 10_000;
export const TRACK_REQUEST_QUOTA_UNLIMITED = -1;
export const TRACK_REQUEST_QUERY_BOUNDS = [3, 100] as const;
export function isTrackRequestQuery(query: string): boolean {
	const text = query.trim();
	const length = [...text].length;
	return length >= TRACK_REQUEST_QUERY_BOUNDS[0] && length <= TRACK_REQUEST_QUERY_BOUNDS[1] &&
		!/\p{Cc}/u.test(text) && /[\p{Alphabetic}\p{N}]{3}/u.test(text);
}
const FULFILMENT_STATES = ['queued', 'matching', 'needs_review', 'fetching', 'pulling', 'ingesting', 'failed', 'playable'] as const;
type FulfilmentState = (typeof FULFILMENT_STATES)[number];
export type RequestFulfilment = { state: FulfilmentState; reason: string | null; retry_version: number | null };
const REQUEST_PROGRESS = ['queued', 'fetching', 'ready', 'incomplete', 'not_found'] as const;
export type RequestProgress = (typeof REQUEST_PROGRESS)[number];

export type TrackRequest = {
	id: string;
	kind: TrackRequestKind;
	mbid: string;
	title: string;
	artist_name: string | null;
	status: TrackRequestStatus;
	created_at: number;
	resolved_at: number | null;
	supporters: number;
	fulfilment?: RequestFulfilment;
	progress?: RequestProgress;
	/** Whether a song of an album that does not play in full can be played. */
	playable?: boolean;
};
export type TrackRequestQuota = { limit: number | null; used: number; remaining: number | null; resets_at: number };
export type TrackRequestSummary = { eligible: boolean; quota: TrackRequestQuota | null; requests: TrackRequest[]; binding: string };
export type TrackRequestState = {
	available: boolean;
	request_id: string | null;
	request_status: TrackRequestStatus | null;
	supporting: boolean;
	open_request: boolean;
	requesters?: number;
};
export type TrackRequestReleaseHit = { mbid: string; title: string; disambiguation?: string; artist_name: string | null; year: number | null };
/** A release's title with what MusicBrainz calls it to tell it from the album's other editions, as "Small Hours (clean)". */
export const editionTitle = (title: string, disambiguation?: string | null) => (disambiguation ? `${title} (${disambiguation})` : title);
export type TrackRequestTrack = TrackRequestState & {
	recording_mbid: string;
	title: string;
	duration_ms: number | null;
	medium_no: number;
	track_no: number;
};
export type TrackRequestRelease = { release: TrackRequestReleaseHit & TrackRequestState; tracks: TrackRequestTrack[] };
export type TrackRequestOutcome = 'created' | 'joined' | 'already_requested';
export type CreatedTrackRequest = {
	id: string;
	outcome: TrackRequestOutcome;
	kind: TrackRequestKind;
	mbid: string;
	title: string;
	artist_name: string | null;
};
/**
 * One edition and position a song request still waits for. A null `release_mbid` means no edition was chosen, and a null
 * `place` that none was stored. `published` says its music is already here. `edition` is null when it can't be named.
 */
export type WantedChoice = {
	release_mbid: string | null;
	place: { medium_no: number; track_no: number } | null;
	published: boolean;
	/** Its one download was never confirmed and is not asked for again, so only an upload brings it. */
	start_unconfirmed: boolean;
	edition: { title: string; disambiguation: string | null; year: number | null } | null;
};
/**
 * `reopened` says an owner put it back by hand, so no publication closes it. Only an open song request has `wanted`; an
 * album request has its own `start_unconfirmed`.
 */
export type AdminTrackRequest = TrackRequest & { revision: number; reopened: boolean; start_unconfirmed: boolean; wanted: WantedChoice[] };
export type PlanTrackRequestFeature = { plan_id: string; enabled: boolean; monthly_quota: number | null; updated_at: number; revision: number };
export type TrackRequestUsage = { user_id: string; used: number; limit: number | null; period_start: number; period_end: number };

const isTrackRequestMbid = (value: unknown): value is string =>
	typeof value === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(value);
const isTrackRequestId = (value: unknown): value is string =>
	typeof value === 'string' && /^[A-Za-z0-9_-]{1,64}$/.test(value);
const isTrackRequestPlanId = (value: unknown): value is string =>
	typeof value === 'string' && /^[a-z0-9-]{1,32}$/.test(value);
export const isTrackRequestQuota = (value: unknown): value is number =>
	typeof value === 'number' && Number.isInteger(value) && value >= TRACK_REQUEST_QUOTA_UNLIMITED &&
		value <= TRACK_REQUEST_QUOTA_MAX;
const isText = (value: unknown): value is string => typeof value === 'string' && value.length > 0;
const isNullableText = (value: unknown): value is string | null => value === null || typeof value === 'string';
const isStatus = (value: unknown): value is TrackRequestStatus =>
	TRACK_REQUEST_STATUSES.includes(value as TrackRequestStatus);
const isKind = (value: unknown): value is TrackRequestKind => TRACK_REQUEST_KINDS.includes(value as TrackRequestKind);
const isSmallInt = (value: unknown): value is number =>
	typeof value === 'number' && Number.isInteger(value) && value >= -32_768 && value <= 32_767;
const invalidApiPlayback = (status: number) =>
	new ApiError(status, 'request_failed', 'Invalid API playback response', null, false);
const invalidRipping = (status: number) =>
	new ApiError(status, 'request_failed', 'Invalid ripping detector response', null, false);
const invalidTrackRequests = (status: number) =>
	new ApiError(status, 'request_failed', 'Invalid track request response', null, false);

function toTrackRequest(value: unknown): TrackRequest | null {
	const row = value as Partial<TrackRequest> | null;
	if (row == null || !isTrackRequestId(row.id) || !isKind(row.kind) || !isTrackRequestMbid(row.mbid) ||
		!isText(row.title) || !isNullableText(row.artist_name) || !isStatus(row.status) || !isEpoch(row.created_at) ||
		(row.resolved_at !== null && !isEpoch(row.resolved_at)) || !isCount(row.supporters)) return null;
	const { id, kind, mbid, title, artist_name, status, created_at, resolved_at, supporters, fulfilment, progress, playable } = row;
	const request: TrackRequest = { id, kind, mbid, title, artist_name, status, created_at, resolved_at, supporters };
	if (progress && REQUEST_PROGRESS.includes(progress)) request.progress = progress;
	if (typeof playable === 'boolean') request.playable = playable;
	if (!fulfilment || !FULFILMENT_STATES.includes(fulfilment.state) ||
		(fulfilment.retry_version !== null && !isCount(fulfilment.retry_version))) return request;
	return { ...request, fulfilment: {
		state: fulfilment.state, retry_version: fulfilment.retry_version,
		reason: typeof fulfilment.reason === 'string' && /^[a-z_]{1,64}$/.test(fulfilment.reason) ? fulfilment.reason : null
	} };
}

function toWantedChoice(value: unknown): WantedChoice | null {
	const row = value as Partial<WantedChoice> | null;
	if (row == null || typeof row.published !== 'boolean' || (row.release_mbid !== null && !isTrackRequestMbid(row.release_mbid))) return null;
	// An older API names no unconfirmed start.
	const { release_mbid, published, start_unconfirmed = false, place, edition } = row;
	if (typeof start_unconfirmed !== 'boolean') return null;
	if (place === undefined || (place && (!release_mbid || !isSmallInt(place.medium_no) || !isSmallInt(place.track_no)))) return null;
	if (edition === undefined || (edition && (!isText(edition.title) || !isNullableText(edition.disambiguation) ||
		(edition.year !== null && !Number.isInteger(edition.year))))) return null;
	return { release_mbid, published, start_unconfirmed, place: place && { medium_no: place.medium_no, track_no: place.track_no },
		edition: edition && { title: edition.title, disambiguation: edition.disambiguation, year: edition.year } };
}

function toAdminTrackRequest(value: unknown): AdminTrackRequest | null {
	const row = toTrackRequest(value);
	if (!row) return null;
	const { revision, reopened, start_unconfirmed = false, wanted } = value as Partial<Record<keyof AdminTrackRequest, unknown>>;
	if (!isCount(revision) || typeof reopened !== 'boolean' || typeof start_unconfirmed !== 'boolean' || !Array.isArray(wanted)) return null;
	const choices = wanted.map(toWantedChoice);
	return choices.every((choice) => choice !== null) ? { ...row, revision, reopened, start_unconfirmed, wanted: choices } : null;
}

function toTrackRequestList<T extends TrackRequest>(value: unknown, max: number, parse: (row: unknown) => T | null): T[] | null {
	if (!Array.isArray(value) || value.length > max) return null;
	const rows = value.map(parse);
	if (!rows.every((row): row is T => row !== null)) return null;
	return new Set(rows.map(({ id }) => id)).size === rows.length ? rows : null;
}

function toTrackRequestQuota(value: unknown): TrackRequestQuota | null {
	const quota = value as Partial<TrackRequestQuota> | null;
	if (quota == null || !isCount(quota.used) || !isEpoch(quota.resets_at) || quota.resets_at === 0) return null;
	const { limit, remaining, used, resets_at } = quota;
	if (limit === null && remaining === null) return { limit, used, remaining, resets_at };
	if (!isCount(limit) || !isCount(remaining) || remaining !== Math.max(0, limit - used)) return null;
	return { limit, used, remaining, resets_at };
}

function toTrackRequestState(value: Record<string, unknown>): TrackRequestState | null {
	const { available, request_id = null, request_status = null, supporting = false, open_request = false, requesters } = value;
	if (typeof available !== 'boolean' || (request_id !== null && !isTrackRequestId(request_id)) ||
		(request_status !== null && !isStatus(request_status)) || (request_id === null) !== (request_status === null) ||
		typeof supporting !== 'boolean' || typeof open_request !== 'boolean' ||
		supporting !== (request_status === 'open') || (supporting && !open_request) ||
		(requesters !== undefined && !isCount(requesters))) return null;
	return requesters === undefined ? { available, request_id, request_status, supporting, open_request }
		: { available, request_id, request_status, supporting, open_request, requesters };
}

function toReleaseHit(value: unknown): TrackRequestReleaseHit | null {
	const row = value as Partial<TrackRequestReleaseHit> | null;
	const disambiguation = row?.disambiguation ?? null;
	if (row == null || !isTrackRequestMbid(row.mbid) || !isText(row.title) || !isNullableText(disambiguation) || !isNullableText(row.artist_name) ||
		(row.year !== null && !isSmallInt(row.year))) return null;
	const name = disambiguation?.trim();
	return { mbid: row.mbid, title: row.title, ...(name && { disambiguation: name }), artist_name: row.artist_name, year: row.year };
}

function toReleaseTrack(value: unknown): TrackRequestTrack | null {
	const row = value as Record<string, unknown> | null;
	const state = row && typeof row === 'object' ? toTrackRequestState(row) : null;
	if (!row || !state || !isTrackRequestMbid(row.recording_mbid) || !isText(row.title) ||
		(row.duration_ms !== null && !(isCount(row.duration_ms) && row.duration_ms <= 2_147_483_647)) ||
		!isSmallInt(row.medium_no) || !isSmallInt(row.track_no)) return null;
	return { ...state, recording_mbid: row.recording_mbid, title: row.title,
		duration_ms: row.duration_ms as number | null, medium_no: row.medium_no, track_no: row.track_no };
}

function toPlanFeature(value: unknown): PlanTrackRequestFeature | null {
	const row = value as { plan_id?: unknown; features?: { track_requests?: Record<string, unknown> } } | null;
	const feature = row?.features?.track_requests;
	const revision = feature?.revision;
	if (!row || !isTrackRequestPlanId(row.plan_id) || feature == null || typeof feature.enabled !== 'boolean' ||
		(feature.monthly_quota !== null && !isTrackRequestQuota(feature.monthly_quota)) || !isEpoch(feature.updated_at) ||
		!isCount(revision))
		return null;
	return { plan_id: row.plan_id, enabled: feature.enabled, monthly_quota: feature.monthly_quota as number | null,
		updated_at: feature.updated_at, revision };
}

const REVOKE_ALL = '/v1/session/revoke-all';
const LOGOUT = '/v1/session/logout';
export class StaleSessionError extends ApiError {}
const staleSession = () => new StaleSessionError(409, 'conflict', 'Could not verify the current session. Try signing out again.');
const COOKIE_MUTATIONS = new Set([
	'/v1/auth/magic/finish', '/v1/auth/passkey/register/finish', '/v1/auth/passkey/login/finish',
	'/v1/session/reauthenticate/finish', '/v1/session/refresh', LOGOUT, REVOKE_ALL
]);

function requiresSessionBinding(path: string, method?: string): boolean {
	const route = path.split('?', 1)[0];
	return ((method === 'POST' || method === 'DELETE') && route.startsWith('/v1/me/devices/')) ||
		(route === '/v1/me/taste/session' && ['GET', 'PUT', 'DELETE'].includes(method ?? '')) ||
		((method === 'PUT' || method === 'DELETE') && /^\/v1\/me\/likes\/track\/[^/]+$/.test(route)) ||
		(method === 'GET' && ([ME_TRACK_REQUESTS, ADMIN_TRACK_REQUESTS, ADMIN_PLAN_FEATURES].includes(route) ||
			route.startsWith(`${ADMIN_TRACK_REQUEST_USAGE}/`))) ||
		(method === 'POST' && [TRACK_REQUESTS, `${TRACK_REQUESTS}/search`, `${TRACK_REQUESTS}/release`, `${TRACK_REQUESTS}/retry`].includes(route)) ||
		(method === 'GET' && route === ADMIN_PLANS) ||
		(method === 'PUT' && (route === ADMIN_MEMBER_PLAN || /^\/v1\/admin\/(?:track-requests\/[^/]+|plan-features\/[^/]+\/track_requests|plans\/[^/]+)$/.test(route))) ||
		(method === 'POST' && route === ADMIN_MEMBER_PLAN_END);
}

export const STREAMING_QUALITIES = ['auto', 'lossless', 'data_saver'] as const;
export const GENDERS = ['woman', 'man', 'non_binary', 'something_else', 'prefer_not_to_say'] as const;
export type StreamingQuality = (typeof STREAMING_QUALITIES)[number];
export type Gender = (typeof GENDERS)[number];

export interface MemberSettings {
	show_unavailable: boolean;
	tailored_recommendations: boolean;
	streaming_quality: StreamingQuality;
	mono_audio: boolean;
	country: string | null;
	birthday: string | null;
	gender: Gender | null;
	email_news: boolean;
	email_new_music: boolean;
	autoplay: boolean;
}

export type MemberLibraryKind = 'album' | 'artist' | 'playlist';
export type MemberLibraryItem = {
	kind: MemberLibraryKind; id: string; title: string; subtitle: string; art_path: string | null;
	saved_at: number; pinned_at: number | null; track_ids?: string[];
};
export type MemberLibraryWrite = Pick<MemberLibraryItem, 'title' | 'subtitle' | 'art_path' | 'track_ids'>;
const LIBRARY_KINDS: readonly unknown[] = ['album', 'artist', 'playlist'];

function toLibraryItem(value: unknown): MemberLibraryItem {
	const row = value as Record<string, unknown> | null;
	const ids = row?.track_ids;
	if (!row || !LIBRARY_KINDS.includes(row.kind) || !isText(row.id) || typeof row.title !== 'string' || typeof row.subtitle !== 'string' ||
		(row.art_path !== null && !(isText(row.art_path) && row.art_path.startsWith('/') && !row.art_path.startsWith('//'))) ||
		!isCount(row.saved_at) || (row.pinned_at !== null && !isCount(row.pinned_at)) ||
		(ids !== undefined && !(Array.isArray(ids) && ids.every((id) => typeof id === 'string')))) {
		throw new Error('Invalid member library');
	}
	return row as MemberLibraryItem;
}

/** `signIn` is whose items these are, if the server says so. The cookie of another sign-in can come, and go again, while a request waits. */
export type MemberLibrary = { items: MemberLibraryItem[]; signIn?: string };

function toMemberLibrary(body: unknown): MemberLibrary {
	const { items, session_binding: signIn } = (body ?? {}) as { items?: unknown; session_binding?: unknown };
	if (!Array.isArray(items)) throw new Error('Invalid member library');
	return { items: items.map(toLibraryItem), ...(validSessionBinding(signIn) && { signIn }) };
}

/** The server answers a write that names another sign-in with 412. An unproven tab names none. */
const of = (signIn: string | null) => signIn ? { [SESSION_BINDING_HEADER]: signIn } : undefined;
const libraryRoute = (kind: MemberLibraryKind, id: string) => `/v1/me/library/${kind}/${encodeURIComponent(id)}`;

/** The sign-in that an answer is for. An API from before those names leaves it out. */
type OfSignIn = { session_binding?: unknown };
/** The header that names the sign-in of a change. */
type Named = Record<string, string>;
export type HiddenTrack = { id: string; title: string; artist: string };
export type HiddenArtist = { id: string; name: string };
export type HiddenList = { tracks: HiddenTrack[]; artists: HiddenArtist[] } & OfSignIn;

export const DEFAULT_MEMBER_SETTINGS: MemberSettings = {
	show_unavailable: true, tailored_recommendations: true, streaming_quality: 'auto', mono_audio: false,
	country: null, birthday: null, gender: null, email_news: false, email_new_music: false, autoplay: true
};

export type TasteKind = 'track' | 'playlist';
export interface TasteExclusion { kind: TasteKind; target_id: string; created_at: number }

function memberSettings(body: unknown): MemberSettings {
	if (typeof (body as { show_unavailable?: unknown } | null)?.show_unavailable !== 'boolean') throw new Error('Invalid member settings');
	return { ...DEFAULT_MEMBER_SETTINGS, ...(body as MemberSettings) };
}

const attachmentName = (header: string | null) =>
	/filename="?([^";]+)"?/i.exec(header ?? '')?.[1]?.split(/[\\/]/).pop() || 'nntune-export.zip';

export class ApiClient {
	private readonly baseUrl: string;
	private readonly fetchFn: FetchFn;
	private readonly signal?: AbortSignal;
	private readonly session?: ApiClientOptions['session'];
	private token: string | null = null;
	private readonly solveChallenge: SolveChallenge;
	private playPass: string | undefined;
	private playToken: { value: string; at: number } | undefined;
	private presolving = false;

	constructor({ baseUrl, fetchFn, signal, session, solveChallenge }: ApiClientOptions) {
		this.solveChallenge = solveChallenge ?? widgetChallenge;
		this.baseUrl = parseApiBaseUrl(baseUrl, true)?.href.replace(/\/+$/, '') ?? '';
		this.signal = signal;
		if (session?.binding !== undefined && !validSessionBinding(session.binding)) {
			throw new Error('Missing or invalid verified session binding');
		}
		this.session = session && { ...session };
		// Default to a wrapper (not a bare `fetch` reference): calling a stored
		// `fetch` as `this.fetchFn(...)` sets `this` to the client instance and
		// browsers/workerd reject it with "Illegal invocation".
		this.fetchFn = fetchFn ?? ((input, init) => fetch(input, init));
	}

	setToken(token: string | null): void {
		if (this.session && token !== null) throw new Error('Account requests use the browser session');
		this.token = token;
	}

	async get<T>(path: string, headers?: Record<string, string>, signal?: AbortSignal): Promise<T> {
		const answer = this.request<T>(path, { method: 'GET', headers, signal });
		if (this.session && path === '/v1/me/likes/session') rememberLikes(this.session, answer.then((data) => (data as OfSignIn | null)?.session_binding));
		return answer;
	}

	async post<T>(path: string, body: unknown, signal?: AbortSignal): Promise<T> {
		return this.postWithSignal<T>(path, body, signal);
	}

	private async postWithSignal<T>(path: string, body: unknown, signal?: AbortSignal): Promise<T> {
		return this.request<T>(path, {
			method: 'POST',
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify(body),
			signal
		});
	}

	async put<T>(path: string, body: unknown, headers?: Record<string, string>): Promise<T> {
		return this.request<T>(path, {
			method: 'PUT',
			headers: { ...headers, 'content-type': 'application/json' },
			body: JSON.stringify(body)
		});
	}

	async writeBrowserPlayback(body: { session_id: string } & ({ track_id: string; play_id?: string; auto_advance?: boolean; client_pub?: string; protocol?: number; check?: true; beside?: true; stop_others?: true; device?: object; visit?: number } | { enabled: boolean }), signal: AbortSignal) {
		const binding = this.session?.binding;
		if (this.baseUrl || !binding) throw new Error('Browser playback requires a verified same-origin session');
		const toggle = 'enabled' in body;
		const send = (challenge?: object) => this.requestWithStatus<unknown>(toggle ? '/v1/me/private-session' : '/v1/plays', {
			method: toggle ? 'PUT' : 'POST', signal, body: JSON.stringify(challenge ? { ...body, challenge } : body),
			headers: { 'content-type': 'application/json', [SESSION_BINDING_HEADER]: binding,
				...(!toggle && { 'x-nntune-browser-playback': '1' }) }
		});
		if (toggle) return send();
		return this.noteChallenge(await this.startWithChallenge(send, signal));
	}

	private async startWithChallenge<R>(send: (challenge?: object) => Promise<R>, signal: AbortSignal): Promise<R> {
		const token = this.playToken && Date.now() - this.playToken.at < CHALLENGE_TOKEN_MS ? this.playToken.value : undefined;
		this.playToken = undefined;
		const hidden = pageHidden();
		try {
			return await send(token || this.playPass ? { token, pass: this.playPass, hidden } : undefined);
		} catch (error) {
			if (!(error instanceof ApiError) || error.code !== 'turnstile_required' || !error.siteKey ||
				pageHidden()) throw error;
			const solved = await this.solveChallenge(error.siteKey, 'play');
			if (signal.aborted) throw error;
			return send({ token: solved, pass: this.playPass, hidden: false });
		}
	}

	private noteChallenge<R extends { data: unknown }>(reply: R): R {
		const { data } = reply;
		if (typeof data !== 'object' || data === null || !('turnstile' in data)) return reply;
		const { turnstile, ...rest } = data as { turnstile?: { pass?: unknown; due?: unknown; site_key?: unknown } } & Record<string, unknown>;
		if (typeof turnstile?.pass === 'string') this.playPass = turnstile.pass;
		if (turnstile?.due === true && typeof turnstile.site_key === 'string') {
			const duration = (rest as { durationMs?: unknown }).durationMs;
			const ahead = typeof duration === 'number' ? Math.max(0, duration - PRESOLVE_BEFORE_END_MS) : 0;
			setTimeout(() => this.presolve(turnstile.site_key as string), ahead);
		}
		return { ...reply, data: rest };
	}

	private presolve(siteKey: string): void {
		if (this.presolving || this.playToken || pageHidden()) return;
		this.presolving = true;
		this.solveChallenge(siteKey, 'play')
			.then((value) => { this.playToken = { value, at: Date.now() }; })
			.catch(() => undefined)
			.finally(() => { this.presolving = false; });
	}

	async fetchPlayPiece(
		trackId: string, tabId: string, playId: string, n: number, signal: AbortSignal,
		read: (response: Response) => Promise<ArrayBuffer>, isPlaying?: () => boolean
	): Promise<PlayPiece> {
		if (this.baseUrl) throw new Error('Protected playback requires a same-origin session');
		if (!Number.isInteger(n) || n < 0 || n > 999_999) throw new RangeError('Invalid piece number');
		const path = `/v1/plays/pieces/${[trackId, tabId, playId].map(encodeURIComponent).join('/')}/${n}`;
		try {
			const { data } = await this.requestWithStatus<ArrayBuffer>(path, { method: 'GET', signal }, { read, isPlaying });
			return { kind: 'piece', bytes: data };
		} catch (error) {
			if (error instanceof ApiError) {
				if (error.status === 429 && error.code === 'piece_budget_exhausted') {
					return { kind: 'budget', retryAfterSeconds: error.retryAfterSeconds ?? null };
				}
				if (error.status === 409 && error.code === 'superseded') return { kind: 'superseded' };
				if (error.status === 404) return { kind: 'not_found' };
			}
			throw error;
		}
	}

	async delete<T>(path: string, headers?: Record<string, string>, body?: unknown, keepalive?: boolean): Promise<T> {
		return this.request<T>(path, body === undefined ? { method: 'DELETE', headers, keepalive } : {
			method: 'DELETE', headers: { ...headers, 'content-type': 'application/json' }, body: JSON.stringify(body), keepalive
		});
	}

	async getMemberSettings(signal?: AbortSignal): Promise<MemberSettings & OfSignIn> {
		return memberSettings(await this.get<unknown>('/v1/me/settings', undefined, signal));
	}

	async putMemberSettings(patch: Partial<MemberSettings>, named?: Named): Promise<MemberSettings> {
		return memberSettings(await this.put<unknown>('/v1/me/settings', patch, named));
	}

	async getTasteExclusions(signal?: AbortSignal): Promise<{ items: TasteExclusion[] } & OfSignIn> {
		const list = await this.get<{ items: TasteExclusion[] }>('/v1/me/taste-exclusions', undefined, signal);
		if (!Array.isArray(list.items)) throw new Error('Invalid taste exclusions');
		return list;
	}

	async setTasteExclusion(kind: TasteKind, targetId: string, on: boolean, named?: Named): Promise<void> {
		const body = { kind, target_id: targetId };
		await (on ? this.put('/v1/me/taste-exclusions', body, named) : this.delete('/v1/me/taste-exclusions', named, body));
	}

	async exportMyData(signal?: AbortSignal): Promise<{ blob: Blob; filename: string }> {
		const { data, headers } = await this.requestWithStatus<Blob>('/v1/me/export', { method: 'POST', signal }, { read: (response) => response.blob() });
		return { blob: data, filename: attachmentName(headers.get('content-disposition')) };
	}

	async getMemberLibrary(signal?: AbortSignal): Promise<MemberLibrary> {
		return toMemberLibrary(await this.get<unknown>('/v1/me/library', undefined, signal));
	}

	async putMemberLibraryItem(kind: MemberLibraryKind, id: string, item: MemberLibraryWrite, signIn: string | null): Promise<MemberLibraryItem> {
		return toLibraryItem(await this.put<unknown>(libraryRoute(kind, id), item, of(signIn)));
	}

	async deleteMemberLibraryItem(kind: MemberLibraryKind, id: string, signIn: string | null): Promise<void> {
		await this.delete<unknown>(libraryRoute(kind, id), of(signIn));
	}

	async pinMemberLibraryItem(kind: MemberLibraryKind, id: string, pinned: boolean, signIn: string | null): Promise<MemberLibraryItem> {
		return toLibraryItem(await this.put<unknown>(`${libraryRoute(kind, id)}/pin`, { pinned }, of(signIn)));
	}

	/** Whose the items are is in the body, so an API that does not know it refuses the import. */
	async importMemberLibrary(items: (MemberLibraryWrite & Pick<MemberLibraryItem, 'kind' | 'id' | 'saved_at'>)[], signIn: string): Promise<MemberLibrary> {
		return toMemberLibrary(await this.post<unknown>('/v1/me/library/import', { session_binding: signIn, items }));
	}

	async getHidden(signal?: AbortSignal): Promise<HiddenList> {
		return this.get<HiddenList>('/v1/me/hidden', undefined, signal);
	}

	async hide(item: { kind: 'track'; id: string; title: string; artist: string } | { kind: 'artist'; id: string; name: string }, named?: Named): Promise<void> {
		await (item.kind === 'track'
			? this.put<unknown>(`/v1/me/hidden/tracks/${item.id}`, { title: item.title, artist: item.artist }, named)
			: this.put<unknown>(`/v1/me/hidden/artists/${item.id}`, { name: item.name }, named));
	}

	async unhide(kind: 'track' | 'artist', id: string, named?: Named): Promise<void> {
		await this.delete<unknown>(`/v1/me/hidden/${kind}s/${id}`, named);
	}

	async requestMagicLink(email: string, signal?: AbortSignal, returnPath?: string | null): Promise<MagicLinkResult> {
		const body = returnPath ? { email, return_path: returnPath } : { email };
		return this.withSigninChallenge((turnstile_token) =>
			this.postWithSignal<MagicLinkResult>('/v1/auth/magic/start', { ...body, turnstile_token }, signal));
	}

	private async withSigninChallenge<T>(send: (token?: string) => Promise<T>): Promise<T> {
		try {
			return await send();
		} catch (error) {
			if (!(error instanceof ApiError) || error.code !== 'turnstile_required' || !error.siteKey) throw error;
			let token: string;
			try {
				token = await this.solveChallenge(error.siteKey, 'signin');
			} catch {
				throw new ApiError(403, 'turnstile_required', 'The security check could not run. Allow challenges.cloudflare.com and try again.');
			}
			return send(token);
		}
	}

	async finishMagicLink(token: string): Promise<MagicLinkResult> {
		return this.post<MagicLinkResult>('/v1/auth/magic/finish', { token });
	}

	async logout(): Promise<void> {
		await this.post<unknown>('/v1/session/logout', {});
	}

	async revokeAllSessions(confirm: () => boolean): Promise<{ ok: true } | undefined> {
		const expected = (await captureAuthFence())?.generation;
		if (typeof window !== 'undefined' && !expected) throw staleSession();
		if (!confirm()) return;
		return (await this.requestWithStatus<{ ok: true }>(REVOKE_ALL, {
			method: 'POST', headers: { 'content-type': 'application/json' }, body: '{}'
		}, { expected })).data;
	}

	async listInviteWindows(signal: AbortSignal) {
		const { data, status, headers } = await this.requestWithStatus<{ windows?: unknown } | null>(
			INVITE_WINDOWS, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const rows = data?.windows;
		if (status !== 200 || !Array.isArray(rows) || rows.length > INVITE_WINDOW_LIMIT ||
			!rows.every(isInviteWindow) || new Set(rows.map(({ id }) => id)).size !== rows.length)
			throw invalidInviteWindows(status);
		return { windows: rows.map(({ id, starts_at, ends_at, note }) => ({ id, starts_at, ends_at, note })),
			serverTime: Date.parse(headers.get('date') ?? '') };
	}

	async writeInviteWindow(input: InviteWindowSchedule | number, signal: AbortSignal): Promise<InviteWindow> {
		const close = typeof input === 'number';
		const { data, status } = await this.requestWithStatus<{ window?: unknown } | null>(
			close ? `${INVITE_WINDOWS}/${input}/close` : INVITE_WINDOWS,
			{ method: 'POST', cache: 'no-store', redirect: 'error', signal,
				...(close ? {} : { headers: { 'content-type': 'application/json' }, body: JSON.stringify(input) }) }
		);
		const row = data?.window;
		if (status !== (close ? 200 : 201) || !isInviteWindow(row) || (close && row.id !== input))
			throw invalidInviteWindows(status);
		return row;
	}

	async listAdminInvites(filter: AdminInviteFilter, signal: AbortSignal): Promise<AdminInvite[]> {
		let path = ADMIN_INVITES;
		if (filter && 'issuer' in filter) {
			if (!isInviteIssuerId(filter.issuer)) throw new TypeError('Invalid issuer user ID');
			path += `/issuer/${filter.issuer}`;
		} else if (filter) {
			if (!INVITE_STATUSES.includes(filter.status)) throw new TypeError('Invalid invite status');
			path += `/status/${filter.status}`;
		}
		const { data, status } = await this.requestWithStatus<{ invites?: unknown } | null>(
			path, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const rows = data?.invites;
		if (status !== 200 || !Array.isArray(rows) || rows.length > ADMIN_INVITE_LIMIT ||
			!rows.every(isAdminInvite) || new Set(rows.map(({ id }) => id)).size !== rows.length)
			throw invalidAdminInvites(status);
		return rows.map(({ id, status, issued_by, expires_at }) => ({ id, status, issued_by, expires_at }));
	}

	// Admin access only: the issue page never shows ledger rows, so a row it cannot parse must not read as "no access".
	async checkAdminInviteAccess(signal: AbortSignal): Promise<void> {
		const { status } = await this.requestWithStatus<unknown>(ADMIN_INVITES, { method: 'GET', cache: 'no-store', redirect: 'error', signal });
		if (status !== 200) throw invalidAdminInvites(status);
	}

	async readAdminInviteTree(id: string, cursor: string | null, signal: AbortSignal): Promise<AdminInviteTreePage> {
		if (!isInviteTreeUserId(id)) throw new TypeError('Invalid user ID');
		const query = cursor === null ? '' : `?${new URLSearchParams({ cursor })}`;
		const { data, status } = await this.requestWithStatus<Partial<AdminInviteTreePage> | null>(
			`/v1/admin/users/${id}/invite-tree${query}`, { method: 'GET', cache: 'no-store', redirect: 'error', signal },
			{ statusOnly: isAdminInviteTreeDenial }
		);
		if (status !== 200 || data?.user_id !== id ||
			(data.inviter_id !== null && !isInviteTreeUserId(data.inviter_id)) ||
			!Array.isArray(data.invitee_ids) || data.invitee_ids.length > 50 || !data.invitee_ids.every(isInviteTreeUserId) ||
			(data.next_cursor !== null && (typeof data.next_cursor !== 'string' || !data.next_cursor.length || data.next_cursor.length > 128)))
			throw new ApiError(status, 'request_failed', 'Invalid invite tree response');
		const { user_id, inviter_id, invitee_ids, next_cursor } = data;
		return { user_id, inviter_id, invitee_ids, next_cursor };
	}

	async issueAdminInvite(input: { email?: string; expires_in_days?: number }, signal: AbortSignal): Promise<IssuedInvite> {
		const { data, status } = await this.requestWithStatus<{ code?: unknown; invite?: Record<string, unknown> } | null>(
			ADMIN_INVITES, { method: 'POST', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify(input) }
		);
		const row = data?.invite;
		if (status !== 201 || !isMemberInviteCode(data?.code) || !isInviteId(row?.id) ||
			row?.kind !== 'admin' || row.status !== 'active' || !isEpoch(row.expires_at) || row.expires_at === 0)
			throw new ApiError(status, 'request_failed', 'Invalid invite issuance response', null, false);
		return { code: data.code, expires_at: row.expires_at };
	}

	async issueAdminInviteBatch(input: { count: number; expires_in_days?: number }, signal: AbortSignal): Promise<{ codes: string[]; expires_at: number }> {
		const { count, expires_in_days } = input;
		if (!Number.isInteger(count) || count < 1 || count > ADMIN_INVITE_BATCH_MAX ||
			(expires_in_days !== undefined && !isInvitePolicyValue('invite_default_expiry_days', expires_in_days)))
			throw new TypeError('Invalid invite batch options');
		const { data, status } = await this.requestWithStatus<{ codes?: unknown; expires_at?: unknown } | null>(
			`${ADMIN_INVITES}/batch`, { method: 'POST', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ count, expires_in_days }) }
		);
		const codes = data?.codes;
		if (status !== 201 || !Array.isArray(codes) || codes.length !== count || !codes.every(isMemberInviteCode) ||
			new Set(codes).size !== count || !isEpoch(data?.expires_at) || data.expires_at === 0)
			throw new ApiError(status, 'request_failed', 'Invalid invite batch response', null, false);
		return { codes, expires_at: data.expires_at };
	}

	async revokeAdminInvite(id: number, signal: AbortSignal): Promise<void> {
		if (!isInviteId(id)) throw new TypeError('Invalid invite ID');
		const { data, status } = await this.requestWithStatus<{ id?: unknown; status?: unknown } | null>(
			`${ADMIN_INVITES}/${id}/revoke`, { method: 'POST', cache: 'no-store', redirect: 'error', signal }
		);
		if (status !== 200 || data?.id !== id || data.status !== 'revoked') throw invalidAdminInvites(status);
	}

	async readInvitePolicy(signal: AbortSignal): Promise<InvitePolicy> {
		const { data, status } = await this.requestWithStatus<{ settings?: InvitePolicy } | null>(
			ADMIN_SETTINGS, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const settings = data?.settings;
		const keys = Object.keys(INVITE_POLICY_BOUNDS) as InvitePolicyKey[];
		if (status !== 200 || !settings || !keys.every((key) => isInvitePolicyValue(key, settings[key])))
			throw invalidAdminSettings(status);
		return settings;
	}

	async writeInvitePolicy(key: InvitePolicyKey, value: number, signal: AbortSignal): Promise<number> {
		const { data, status } = await this.requestWithStatus<{ key?: unknown; value?: unknown } | null>(
			`${ADMIN_SETTINGS}/${key}`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ value }) }
		);
		if (status !== 200 || data?.key !== key || data.value !== value || !isInvitePolicyValue(key, data.value))
			throw invalidAdminSettings(status);
		return data.value;
	}

	async readMemberInvites(signal: AbortSignal): Promise<MemberInviteSummary> {
		const { data, status } = await this.requestWithStatus<unknown>(
			MEMBER_INVITES, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		if (status !== 200 || !isMemberInviteSummary(data))
			throw new ApiError(status, 'request_failed', 'Invalid invite summary response', null, false);
		return data;
	}

	async readMemberInviteHistory(cursor: string | null, signal: AbortSignal): Promise<MemberInviteHistory> {
		const query = cursor === null ? '' : `?cursor=${encodeURIComponent(cursor)}`;
		const { data, status } = await this.requestWithStatus<{ invites?: unknown; next_cursor?: unknown } | null>(
			`${MEMBER_INVITES}/history${query}`, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		if (status !== 200 || !Array.isArray(data?.invites) || !data.invites.every(isMemberInviteHistoryRow) ||
			(data.next_cursor !== null && (typeof data.next_cursor !== 'string' || !data.next_cursor)))
			throw new ApiError(status, 'request_failed', 'Invalid invite history response', null, false);
		return {
			invites: data.invites.map(({ id, created_at, expires_at, status }) => ({ id, created_at, expires_at, status })),
			next_cursor: data.next_cursor
		};
	}

	async issueMemberInvite(signal: AbortSignal): Promise<IssuedInvite> {
		const { data, status } = await this.requestWithStatus<Partial<IssuedInvite> | null>(
			MEMBER_INVITES, { method: 'POST', cache: 'no-store', redirect: 'error', signal }
		);
		if (status !== 201 || !isMemberInviteCode(data?.code) ||
			typeof data.expires_at !== 'number' || !Number.isSafeInteger(data.expires_at) ||
			data.expires_at <= 0 || data.expires_at > 8_640_000_000_000) {
			throw new ApiError(status, 'request_failed', 'Invalid invite response', null, false);
		}
		return { code: data.code, expires_at: data.expires_at };
	}

	async readSessionBinding(signal: AbortSignal, purpose: 'page' | 'fallback' = 'page'): Promise<string> {
		const answer = this.requestWithStatus<{ session_binding?: unknown; protected_player?: unknown } | null>(
			'/v1/me/likes/session', { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		).then(({ data, status }) => {
			if (status !== 200 || !validSessionBinding(data?.session_binding)) throw invalidTrackRequests(status);
			if (this.session && data.protected_player === false) noteProtectedPlayer(data.session_binding, false);
			return data.session_binding;
		});
		// A speculative check belongs to its list until that list fails. Page checks count in dispatch order.
		if (this.session && purpose === 'page') rememberLikes(this.session, answer);
		return answer;
	}

	async readTrackRequests(signal: AbortSignal): Promise<TrackRequestSummary> {
		const { data, status } = await this.requestWithStatus<Partial<Record<keyof TrackRequestSummary | 'session_binding', unknown>> | null>(
			ME_TRACK_REQUESTS, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const requests = toTrackRequestList(data?.requests, 100, toTrackRequest);
		const quota = data?.quota === null ? null : toTrackRequestQuota(data?.quota);
		const binding = data?.session_binding;
		if (status !== 200 || typeof data?.eligible !== 'boolean' || !requests || !validSessionBinding(binding) ||
			(data.quota !== null && !quota) || (data.eligible !== (quota !== null)))
			throw invalidTrackRequests(status);
		return { eligible: data.eligible, quota, requests, binding };
	}

	async searchTrackRequestReleases(query: string, signal: AbortSignal): Promise<TrackRequestReleaseHit[]> {
		if (!isTrackRequestQuery(query)) throw new TypeError('Invalid track request query');
		const { data, status } = await this.requestWithStatus<{ releases?: unknown } | null>(
			`${TRACK_REQUESTS}/search`, { method: 'POST', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ query: query.trim() }) }
		);
		const rows = Array.isArray(data?.releases) && data.releases.length <= 20 ? data.releases.map(toReleaseHit) : null;
		if (status !== 200 || !rows || !rows.every((row): row is TrackRequestReleaseHit => row !== null))
			throw invalidTrackRequests(status);
		return rows;
	}

	async readTrackRequestRelease(mbid: string, signal: AbortSignal): Promise<TrackRequestRelease> {
		if (!isTrackRequestMbid(mbid)) throw new TypeError('Invalid release MBID');
		const { data, status } = await this.requestWithStatus<{ release?: unknown; tracks?: unknown } | null>(
			`${TRACK_REQUESTS}/release`, { method: 'POST', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ mbid }) }
		);
		const hit = toReleaseHit(data?.release);
		const state = hit ? toTrackRequestState(data?.release as Record<string, unknown>) : null;
		const tracks = Array.isArray(data?.tracks) && data.tracks.length <= 500 ? data.tracks.map(toReleaseTrack) : null;
		if (status !== 200 || !hit || !state || hit.mbid.toLowerCase() !== mbid.toLowerCase() || !tracks ||
			!tracks.every((row): row is TrackRequestTrack => row !== null))
			throw invalidTrackRequests(status);
		return { release: { ...hit, ...state }, tracks };
	}

	/** `release` is the release a song was picked on; only a recording request names one. */
	async createTrackRequest(kind: TrackRequestKind, mbid: string, signal: AbortSignal, release?: string | null, place?: Place): Promise<CreatedTrackRequest> {
		if ((place && (!release || !isCount(place.medium_no) || !isCount(place.track_no) || place.medium_no > 32767 || place.track_no > 32767)) ||
			!isKind(kind) || !isTrackRequestMbid(mbid) || (release && (kind !== 'recording' || !isTrackRequestMbid(release))))
			throw new TypeError('Invalid track request target');
		const release_mbid = release ? release.toLowerCase() : null;
		const { data, status } = await this.requestWithStatus<(Partial<CreatedTrackRequest> & { release_mbid?: unknown; place?: Place | null }) | null>(
			TRACK_REQUESTS, { method: 'POST', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ kind, mbid, ...(release_mbid && { release_mbid }), place }) }
		);
		const outcome = data?.outcome;
		if (!isTrackRequestId(data?.id) || (status === 201 ? outcome !== 'created'
			: status !== 200 || (outcome !== 'joined' && outcome !== 'already_requested')) ||
			data.kind !== kind || data.mbid !== mbid.toLowerCase() || (data.release_mbid ?? null) !== release_mbid ||
			data.place?.medium_no !== place?.medium_no || data.place?.track_no !== place?.track_no ||
			!isText(data.title) || !isNullableText(data.artist_name))
			throw invalidTrackRequests(status);
		return { id: data.id, outcome: outcome as TrackRequestOutcome, kind, mbid: data.mbid, title: data.title,
			artist_name: data.artist_name };
	}

	async retryTrackRequest(id: string, expected_version: number, signal: AbortSignal): Promise<void> {
		if (!isTrackRequestId(id) || !isCount(expected_version)) throw new TypeError('Invalid request retry');
		const { data, status } = await this.requestWithStatus<{ state?: unknown } | null>(
			`${TRACK_REQUESTS}/retry`, { method: 'POST', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ id, expected_version }) }
		);
		if (status !== 200 || data?.state !== 'queued') throw invalidTrackRequests(status);
	}

	async readAdminTrackRequests(signal: AbortSignal): Promise<{ requests: AdminTrackRequest[]; binding: string }> {
		const { data, status } = await this.requestWithStatus<{ requests?: unknown; session_binding?: unknown } | null>(
			ADMIN_TRACK_REQUESTS, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const rows = toTrackRequestList(data?.requests, 200, toAdminTrackRequest);
		const binding = data?.session_binding;
		if (status !== 200 || !rows || !validSessionBinding(binding)) throw invalidTrackRequests(status);
		return { requests: rows, binding };
	}

	async setAdminTrackRequestStatus(id: string, next: TrackRequestStatus,
		expected: Pick<AdminTrackRequest, 'status' | 'revision'>, signal: AbortSignal): Promise<TrackRequestStatus> {
		if (!isTrackRequestId(id) || !isStatus(next) || !isStatus(expected.status) || !isCount(expected.revision))
			throw new TypeError('Invalid track request status change');
		const { data, status } = await this.requestWithStatus<{ id?: unknown; status?: unknown; previous_status?: unknown } | null>(
			`${ADMIN_TRACK_REQUESTS}/${id}`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify({ status: next, expected_status: expected.status, expected_revision: expected.revision }) }
		);
		if (status !== 200 || data?.id !== id || data.status !== next || data.previous_status !== expected.status)
			throw invalidTrackRequests(status);
		return next;
	}

	async readAdminPlanFeatures(signal: AbortSignal): Promise<{ plans: PlanTrackRequestFeature[]; binding: string }> {
		const { data, status } = await this.requestWithStatus<{ plans?: unknown; session_binding?: unknown } | null>(
			ADMIN_PLAN_FEATURES, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const rows = Array.isArray(data?.plans) && data.plans.length <= 50 ? data.plans.map(toPlanFeature) : null;
		const binding = data?.session_binding;
		if (status !== 200 || !rows || !rows.every((row): row is PlanTrackRequestFeature => row !== null) ||
			new Set(rows.map(({ plan_id }) => plan_id)).size !== rows.length || !validSessionBinding(binding))
			throw invalidTrackRequests(status);
		return { plans: rows, binding };
	}

	async readAdminTrackRequestUsage(userId: string, signal: AbortSignal): Promise<TrackRequestUsage> {
		if (!isInviteTreeUserId(userId)) throw new TypeError('Invalid member id');
		const { data, status } = await this.requestWithStatus<Record<string, unknown> | null>(
			`${ADMIN_TRACK_REQUEST_USAGE}/${userId}`, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const { used, limit, period_start: start, period_end: end } = data ?? {};
		if (status !== 200 || data?.user_id !== userId || !isCount(used) || (limit !== null && !isCount(limit)) ||
			!isEpoch(start) || !isEpoch(end) || end <= start)
			throw invalidTrackRequests(status);
		return { user_id: userId, used, limit, period_start: start, period_end: end };
	}

	/** The body is validated by `readHeldTrack`, kept out of this shared bundle. */
	async identifyAlbum(body: { files: unknown[]; releases: string[] }, signal: AbortSignal): Promise<unknown> {
		return this.albumCall(`${ADMIN_ALBUMS}/identify`, { method: 'POST', cache: 'no-store', redirect: 'error', signal,
			headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
	}

	async putAlbumTrack(release: string, at: { disc: number; track: number }, file: Blob, signal: AbortSignal): Promise<unknown> {
		return this.albumCall(`${ADMIN_ALBUMS}/${release}/tracks/${at.disc}/${at.track}`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
			headers: { 'content-type': 'audio/flac' }, body: file }, ALBUM_TRACK_TIMEOUT_MS);
	}

	async completeAlbum(release: string, signal: AbortSignal): Promise<unknown> {
		return this.albumCall(`${ADMIN_ALBUMS}/${release}/complete`, { method: 'POST', cache: 'no-store', redirect: 'error', signal });
	}

	private async albumCall(path: string, init: RequestInit, timeoutMs?: number): Promise<unknown> {
		const { data, status } = await this.requestWithStatus<unknown>(path, init, { timeoutMs });
		if (status !== 200) throw new ApiError(status, 'request_failed', 'Invalid album response', null, false);
		return data;
	}

	async readApiPlayback(signal: AbortSignal): Promise<ApiPlaybackOverview> {
		const { data, status } = await this.requestWithStatus<Record<string, unknown> | null>(
			ADMIN_API_PLAYBACK, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const { switch: on, holders, approved_total, holders_total, would_lose_total } = data ?? {};
		if (status !== 200 || typeof on !== 'boolean' || !Array.isArray(holders) || holders.length > 200 ||
			!holders.every(isApiPlaybackHolder) || !isCount(approved_total) || !isCount(holders_total) || !isCount(would_lose_total))
			throw invalidApiPlayback(status);
		return { switch: on, holders, approved_total, holders_total, would_lose_total };
	}

	async readPlanStreams(signal: AbortSignal): Promise<PlanStreams[]> {
		const { data, status } = await this.requestWithStatus<{ plans?: PlanStreams[] } | null>(
			ADMIN_PLAN_STREAMS, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const plans = data?.plans;
		if (status !== 200 || !Array.isArray(plans) || plans.length > 50 ||
			!plans.every((row) => isTrackRequestPlanId(row?.plan_id) && isPlanStreams(row.max_concurrent_streams)) ||
			new Set(plans.map(({ plan_id }) => plan_id)).size !== plans.length)
			throw invalidPlanStreams(status);
		return plans.map(({ plan_id, max_concurrent_streams }) => ({ plan_id, max_concurrent_streams }));
	}

	/** `expected` is the limit the owner was looking at. The API answers 409 once it is another one. */
	async writePlanStreams(plan: string, value: number, expected: number, signal: AbortSignal): Promise<number> {
		if (!isTrackRequestPlanId(plan) || !isPlanStreams(value) || !isPlanStreams(expected)) throw new TypeError('Invalid plan streams change');
		const { data, status } = await this.requestWithStatus<Record<string, unknown> | null>(
			`${ADMIN_PLAN_STREAMS}/${plan}`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ max_concurrent_streams: value, expected }) }
		);
		if (status !== 200 || data?.plan_id !== plan || data.max_concurrent_streams !== value) throw invalidPlanStreams(status);
		return value;
	}

	async readRippingSuspects(signal: AbortSignal): Promise<RippingOverview> {
		const { data, status } = await this.requestWithStatus<Record<string, unknown> | null>(
			ADMIN_RIPPING, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const { enabled, window_days, truncated, suspects } = data ?? {};
		if (status !== 200 || typeof enabled !== 'boolean' || !isCount(window_days) || typeof truncated !== 'boolean' ||
			!Array.isArray(suspects) || suspects.length > 200 || !suspects.every(isRippingSuspect))
			throw invalidRipping(status);
		return { enabled, window_days, truncated, suspects };
	}

	async setRippingDetector(on: boolean, signal: AbortSignal): Promise<boolean> {
		const { data, status } = await this.requestWithStatus<{ key?: unknown; value?: unknown } | null>(
			`${ADMIN_SETTINGS}/ripping_detector`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ value: on ? 1 : 0 }) }
		);
		if (status !== 200 || data?.key !== 'ripping_detector' || data.value !== (on ? 1 : 0)) throw invalidRipping(status);
		return on;
	}

	async setApiPlaybackApproval(userId: string, approved: boolean, signal: AbortSignal): Promise<boolean> {
		if (!isMemberId(userId) || typeof approved !== 'boolean') throw new TypeError('Invalid API playback approval');
		const { data, status } = await this.requestWithStatus<Record<string, unknown> | null>(
			`${ADMIN_API_PLAYBACK}/${userId}`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ approved }) }
		);
		if (status !== 200 || data?.user_id !== userId || data.approved !== approved) throw invalidApiPlayback(status);
		return approved;
	}

	async setApiPlaybackSwitch(on: boolean, signal: AbortSignal): Promise<boolean> {
		const { data, status } = await this.requestWithStatus<{ key?: unknown; value?: unknown } | null>(
			`${ADMIN_SETTINGS}/api_playback_approval_required`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ value: on ? 1 : 0 }) }
		);
		if (status !== 200 || data?.key !== 'api_playback_approval_required' || data.value !== (on ? 1 : 0))
			throw invalidApiPlayback(status);
		return on;
	}

	async writeAdminPlanFeature(plan: string, input: { enabled: boolean; monthly_quota: number; expected_revision: number },
		signal: AbortSignal): Promise<{ enabled: boolean; monthly_quota: number }> {
		const { enabled, monthly_quota, expected_revision } = input;
		if (!isTrackRequestPlanId(plan) || plan === 'free' || typeof enabled !== 'boolean' || !isTrackRequestQuota(monthly_quota) ||
			!isCount(expected_revision))
			throw new TypeError('Invalid plan feature change');
		const { data, status } = await this.requestWithStatus<Record<string, unknown> | null>(
			`${ADMIN_PLAN_FEATURES}/${plan}/track_requests`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ enabled, monthly_quota, expected_revision }) }
		);
		if (status !== 200 || data?.plan_id !== plan || data.feature !== 'track_requests' ||
			data.enabled !== enabled || data.monthly_quota !== monthly_quota)
			throw invalidTrackRequests(status);
		return { enabled, monthly_quota };
	}

	async mintCredential(input: CredentialsMintInput): Promise<MintedCredential> {
		return this.post<MintedCredential>('/v1/credentials', toCredentialsMintBody(input));
	}

	async listCredentials(): Promise<CredentialsList> {
		return this.get<CredentialsList>('/v1/credentials');
	}

	async revokeCredential(id: string): Promise<{ ok: true }> {
		return this.request<{ ok: true }>(`/v1/credentials/${encodeURIComponent(id)}`, {
			method: 'DELETE'
		});
	}

	async registerStart(email: string, signal?: AbortSignal, inviteCode?: string): Promise<RegisterStartResponse> {
		const { data, status } = await this.withSigninChallenge((turnstile_token) => this.requestWithStatus<unknown>(
			'/v1/auth/passkey/register/start',
			{
				method: 'POST',
				redirect: 'error',
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify({ email, invite_code: inviteCode, turnstile_token }),
				signal
			}
		));
		return validateRegisterStart(data, status);
	}

	async registerFinish(input: RegisterFinishInput, signal?: AbortSignal): Promise<RegisterFinishResponse> {
		return this.request<RegisterFinishResponse>('/v1/auth/passkey/register/finish', {
			method: 'POST',
			redirect: 'error',
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify(toRegisterFinishBody(input)),
			signal
		});
	}

	async loginStart(email: string, signal?: AbortSignal): Promise<LoginStartResponse> {
		const { data, status } = await this.withSigninChallenge((turnstile_token) => this.requestWithStatus<unknown>(
			'/v1/auth/passkey/login/start',
			{
				method: 'POST',
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify({ email, turnstile_token }),
				signal
			}
		));
		return validateLoginStart(data, status);
	}

	async loginFinish(input: LoginFinishInput, signal?: AbortSignal): Promise<MagicLinkResult> {
		return this.postWithSignal<MagicLinkResult>(
			'/v1/auth/passkey/login/finish',
			toLoginFinishBody(input),
			signal
		);
	}

	async reauthenticateStart(signal?: AbortSignal): Promise<LoginStartResponse> {
		const { data, status } = await this.requestWithStatus<unknown>(
			'/v1/session/reauthenticate/start',
			{
				signal,
				method: 'POST',
				headers: { 'content-type': 'application/json' },
				body: JSON.stringify({})
			}
		);
		return validateLoginStart(data, status);
	}

	async reauthenticateFinish(input: LoginFinishInput, signal?: AbortSignal): Promise<MagicLinkResult> {
		return this.request<MagicLinkResult>('/v1/session/reauthenticate/finish', {
			method: 'POST',
			signal,
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify(toLoginFinishBody(input))
		});
	}

	protected async request<T>(path: string, init: RequestInit): Promise<T> {
		return (await this.requestWithStatus<T>(path, init)).data;
	}

	private async requestWithStatus<T>(
		path: string,
		init: RequestInit,
		{ expected, statusOnly, read, timeoutMs = API_REQUEST_TIMEOUT_MS, isPlaying }: {
			expected?: string;
			statusOnly?: (status: number) => boolean;
			read?: (response: Response) => Promise<T>;
			timeoutMs?: number;
			isPlaying?: () => boolean;
		} = {}
	): Promise<{ data: T; status: number; headers: Headers }> {
		const route = path.split('?', 1)[0];
		if (!route.startsWith('/') || route.startsWith('//') || route.includes('\\') ||
			/[\u0000-\u0020\u007f#]/.test(path) || /\/(?:\.|%2e){1,2}(?:\/|$)/i.test(route)) {
			throw new Error('Invalid API request path');
		}
		const url = `${this.baseUrl}${path}`;
		// Root-relative fetches resolve against the document's base URL.
		if (!this.baseUrl && typeof document !== 'undefined' &&
			new URL(url, document.baseURI).origin !== document.location.origin) {
			throw new Error('API request must stay on the application origin');
		}
		const headers: Record<string, string> = {
			...PAGE,
			...(COOKIE_MUTATIONS.has(route) && KEEPS_UNSENT),
			...((init.headers as Record<string, string> | undefined) ?? {}),
			accept: 'application/json'
		};
		if (this.token !== null) headers['authorization'] = `Bearer ${this.token}`;
		const session = this.session;
		if (session && Object.keys(headers).some((name) => name.toLowerCase() === 'authorization')) {
			throw new Error('Account requests use the browser session');
		}
		const bound = requiresSessionBinding(path, init.method);
		if (bound) {
			if (!session?.binding) throw new Error('Missing verified session binding');
			headers[SESSION_BINDING_HEADER] = session.binding;
		}

		const controller = new AbortController();
		const bodyDeadline = new AbortController();
		const callerSignal = init.signal ?? this.signal;
		const retirement = session && (!bound || init.method === 'GET') ? session.owner.signal : undefined;
		const assertCurrent = () => {
			callerSignal?.throwIfAborted();
			session?.owner.signal.throwIfAborted();
			if (session && !session.owner.isCurrent()) throw new DOMException('Account session ended', 'AbortError');
		};
		assertCurrent();
		const onCallerAbort = () => controller.abort(callerSignal?.reason);
		const onRetire = () => controller.abort(retirement?.reason);
		callerSignal?.addEventListener('abort', onCallerAbort, { once: true });
		retirement?.addEventListener('abort', onRetire, { once: true });
		let timedOut = false;
		let requestId: string | undefined;
		const timer = setTimeout(() => {
			timedOut = true;
			controller.abort(new DOMException(`request timed out after ${timeoutMs}ms`, 'TimeoutError'));
			bodyDeadline.abort(controller.signal.reason);
		}, timeoutMs);
		try {
			assertCurrent();
			const signal = controller.signal;
			const aborted = new Promise<never>((_, reject) => {
				signal.addEventListener('abort', () => reject(signal.reason), { once: true });
			});
			const dispatch = async () => this.fetchFn(url, {
				...init,
				...(session && { cache: 'no-store' } as const),
				redirect: 'error',
				signal,
				headers,
				credentials: 'include'
			});
			const intent = route === REVOKE_ALL ? { stale: staleSession(), revocation: { generation: expected } }
				: route === LOGOUT ? { stale: staleSession() } : undefined;
			const pending = init.method === 'POST' && COOKIE_MUTATIONS.has(route)
				? runAuthMutation(signal, dispatch, intent) : dispatch();
			const response = await Promise.race([aborted, pending]);
			assertCurrent();
			requestId = responseReference(response.headers);
			if (!response.ok) {
				if (statusOnly?.(response.status)) {
					void response.body?.cancel().catch(() => undefined);
					const { code, message } = parseErrorBody(null, response.status);
					throw new ApiError(response.status, code, message, null, false);
				}
				const limits = response.status === 402 || response.status === 429
					? import('../billing/planLimit.js').catch(() => null) : null;
				let body: unknown = null;
				try {
					body = await Promise.race([aborted, readCappedJson(response, bodyDeadline.signal)]);
				} catch (error) {
					if (session) assertCurrent();
					if (timedOut && !(init.method === 'GET' &&
						[MEMBER_INVITES, `${MEMBER_INVITES}/history`].includes(route) &&
						[401, 403, 404, 409].includes(response.status))) throw this.timeoutError();
					if (isJsonBodyTooLarge(error)) {
						const parsed = parseErrorBody(null, response.status);
						throw new ApiError(response.status, parsed.code, parsed.message, null, false);
					}
				}
				assertCurrent();
				requestId ??= responseReference(response.headers, body);
				const parsed = parseErrorBody(body, response.status);
				// A per-minute throttle, and a device syncing again too soon, are pacing, not a plan limit.
				const throttled = response.status === 429 && /^\/v1\/(?:me\/)?track-requests(?:\/|$)|^\/v1\/me\/devices\//.test(route);
				const paywall = throttled || !limits ? null : (await limits)?.paywallFromResponse({
					status: response.status, headers: response.headers, body, piecePlaying: isPlaying?.()
				}) ?? null;
				if (limits) assertCurrent();
				const failure = new ApiError(response.status, parsed.code, parsed.message, paywall, parsed.retryable);
				failure.body = body;
				const siteKey = (body as { site_key?: unknown } | null)?.site_key;
				if (parsed.code === 'turnstile_required' && typeof siteKey === 'string') failure.siteKey = siteKey;
				const wait = response.headers.get('retry-after');
				if (wait && /^\d{1,6}$/.test(wait)) failure.retryAfterSeconds = Number(wait);
				throw failure;
			}
			if (response.status === 204) {
				void response.body?.cancel().catch(() => undefined);
				return { data: undefined as T, status: 204, headers: response.headers };
			}
			try {
				const data = (await Promise.race([aborted, read ? read(response) : readCappedJson(response, bodyDeadline.signal)])) as T;
				assertCurrent();
				return { data, status: response.status, headers: response.headers };
			} catch (error) {
				if (session) assertCurrent();
				if (timedOut) throw this.timeoutError();
				if (isJsonBodyTooLarge(error)) {
					const parsed = parseErrorBody(null, response.status);
					throw new ApiError(response.status, parsed.code, parsed.message, null, false);
				}
				if (!(error instanceof SyntaxError)) throw error;
				const parsed = parseErrorBody(null, response.status);
				throw new ApiError(response.status, parsed.code, parsed.message, null, false);
			}
		} catch (error) {
			if (error instanceof ApiError) {
				error.requestId = requestId;
				if (error.status >= 500) showRequestReference(requestId);
				throw error;
			}
			if (timedOut) throw this.timeoutError();
			throw error;
		} finally {
			clearTimeout(timer);
			callerSignal?.removeEventListener('abort', onCallerAbort);
			retirement?.removeEventListener('abort', onRetire);
		}
	}

	private timeoutError(): ApiError {
		return new ApiError(
			504,
			'request_timeout',
			`request timed out after ${API_REQUEST_TIMEOUT_MS}ms deadline`,
			null,
			true
		);
	}
}

/** Starts `write` as `owner` once, or never. The lock keeps another account from signing in until it has settled, or `ms` at most: a hung write must not block a sign-out.
 *  Kept here because a file of its own adds a chunk to every page's list, and /login is at its size limit. */
export async function holdOwner<T>(owner: AccountSession, write: () => T | Promise<T>, ms = 2000) {
	let sent: { reply: Promise<T> } | undefined;
	// A slow browser can take too long to say whether an account is changing. Nothing has started then, so it is asked again.
	for (let tries = 0; !sent && tries < 3 && owner.isCurrent(); tries++) await owner.run(() => {
		sent = { reply: (async () => write())() };
		return Promise.race([sent.reply, new Promise((resolve) => setTimeout(resolve, ms))]);
	});
	return sent;
}

export const accountApi = (owner: AccountSession) =>
	new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });

/** Sends one request as `owner`. */
export async function asOwner<T>(owner: AccountSession, send: (api: ApiClient, owner: AccountSession) => Promise<T>): Promise<T> {
	const sent = await holdOwner(owner, () => send(accountApi(owner), owner), 0);
	if (!sent) throw new Error('Account changed');
	return sent.reply;
}

type ObservedAccount = ReturnType<typeof observeAccountSession>;

/**
 * Call it at the press, before anything waits. It sends for the listener who pressed (`asker`, if the page already holds their session) or for nobody.
 * A press made during a sign-in, or on what the page still showed of an earlier listener, is nobody's. The next press works.
 */
export function bindPress(account: ObservedAccount, asker?: AccountSession) {
	const known = asker ?? actingListener();
	const leftBehind = account.prepare() && !known;
	const presser: Listener = known ?? currentListener();
	const marks = signInMarks(), nobodys = presser.interrupted ?? signingIn();
	// The store then also hears when this session ends.
	const captured = signInSettled().then(() => account.capture()).catch(() => undefined);
	return {
		fresh: presser.settledAtPress,
		isCurrent: () => !leftBehind && presser.isCurrent(),
		/** Whether to say that it failed. A listener who left while the press waited is told nothing. `kept`: the store has not changed listeners since. */
		async tells(kept = true) {
			// A page that finds out about a switch takes back what it has said, so it finds out first.
			await captured;
			return leftBehind || (kept && presser.isCurrent()) || await nobodys || !!await marks;
		},
		async send<T>(request: (api: ApiClient, owner: AccountSession) => Promise<T>): Promise<T> {
			const owner = 'run' in presser ? presser as AccountSession : await captured;
			if (leftBehind || !owner || await nobodys || !presser.isCurrent()) throw new Error('Account changed');
			return asOwner(owner, request);
		}
	};
}

class NoAccountSession extends Error {}
const SIGN_IN_TURNS = 3, FIRST_RETRY_MS = 1_000, LAST_RETRY_MS = 30_000;

/** For a store that keeps something of the listener. Another sign-in can take the lock as soon as the last one lets go, so this waits again behind it. */
export async function accountClient(account: ObservedAccount): Promise<ApiClient> {
	for (let turn = 1; turn <= SIGN_IN_TURNS; turn++) {
		await signInSettled();
		account.prepare();
		const owner = await account.capture();
		if (owner) return new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
	}
	throw new NoAccountSession('No account session');
}

/** Loads such a store again once its account has changed. While the browser cannot say who is signed in, that is asked again, less and less often. */
export function reloadAfterSwitch(load: () => unknown) {
	let wait = 0, timer: ReturnType<typeof setTimeout> | undefined;
	return {
		start() {
			clearTimeout(timer);
			wait = FIRST_RETRY_MS;
			queueMicrotask(load);
		},
		failed(cause: unknown) {
			clearTimeout(timer);
			if (!wait || !(cause instanceof NoAccountSession)) return void (wait = 0);
			timer = setTimeout(load, wait);
			wait = Math.min(2 * wait, LAST_RETRY_MS);
		},
		done() {
			clearTimeout(timer);
			wait = 0;
		}
	};
}

// What follows is only for signed-in pages. In a file of its own it would be one more chunk, and each of those makes /login longer by its name in the lists of lazy files.

/** What answers said of an account session's sign-in, and before that the last check of whose the data in this browser is. */
const named = new WeakMap<AccountSession, string>(), checked = new WeakMap<AccountSession, string | undefined>();
/** The last one that turned out to be over. Storage that takes no writes still tells of it. */
let over: string | undefined;

function libraryBinding(session: AccountSession) {
	const [at, signIn] = storageOwner();
	return at === session.generation && signIn !== over && validSessionBinding(signIn) ? signIn : undefined;
}

/** Only the first check can authorize a change. A later one can rule it out. */
function checkedAtFirst(session: AccountSession): string | undefined {
	if (!checked.has(session)) checked.set(session, libraryBinding(session));
	return checked.get(session);
}
const signInOf = (session: AccountSession) => checkedAtFirst(session) ?? named.get(session);

/** The page missed a sign-in. A new generation ends every session from before it, in every tab, as a sign-in in another tab does.
 *  A browser that is busy skips it, so it is tried again for as long as the session is there. */
async function missedSignIn(session: AccountSession) {
	for (let tries = 0; tries < 3 && session.isCurrent(); tries++) {
		if (tries) await signInSettled();
		await session.run(() => {
			over = signInOf(session);
			try { window.localStorage.setItem(AUTH_GENERATION_KEY, crypto.randomUUID()); } catch {}
			endSessions();
		});
	}
}

// Keep the first check, including a failure. A later one could name a different listener.
const likes = new WeakMap<AccountSession, Promise<string | undefined>>();
// A faster reply from another store cannot identify the listener while the first read is pending.
const firstPending = new WeakMap<AccountSession, { account: ObservedAccount; earlier?: Promise<string | undefined> }>();
const conflicts = new WeakSet<AccountSession>();
class ChoiceConflict extends Error {}

function checkedBinding(owner: AccountSession, binding: unknown, expected?: string) {
	if (!owner.isCurrent() || !validSessionBinding(binding)) return;
	const known = signInOf(owner), current = libraryBinding(owner);
	if ([expected, known, current].some((value) => value !== undefined && value !== binding)) {
		conflicts.add(owner);
		return;
	}
	return binding;
}

function rememberLikes({ owner, binding }: NonNullable<ApiClientOptions['session']>, answer: Promise<unknown>) {
	checkedAtFirst(owner);
	const checked = answer.then((value) => checkedBinding(owner, value, binding), () => undefined);
	if (!likes.has(owner)) likes.set(owner, checked);
}

export const needsReload = (cause: unknown) => cause instanceof ApiError && !!cause.needsReload;
const refused = (cause: unknown): cause is ApiError => cause instanceof ApiError && cause.status === 412;
export const isOtherSignIn = (cause: unknown) => cause instanceof ChoiceConflict || refused(cause);

/** The hidden list, the account settings or the taste profile, and whose the page got. Every change names that sign-in, and the API stores nothing (412) if the cookie
 *  is of another one by then. That cookie can come without any other sign of it in the browser. `startOver` drops what the page got and asks again. */
export function ownChoices(account: ObservedAccount, startOver: () => void) {
	type Check = Promise<string | undefined>;
	type Question = { session: AccountSession; earlier?: Check; unconfirmed?: Check; fallback?: Check; signIn: string | undefined | Check };
	let last: Question | undefined;
	return {
		/** An answer for another sign-in than the page's is dropped. */
		async read<T extends OfSignIn>(ask: (api: ApiClient) => Promise<T>, hidden = false) {
			const api = await accountClient(account), session = heldAccountSession(), answer = ask(api);
			let question: Question | undefined;
			// A check started after a slow list fails could already be for the next listener.
			const fallback = hidden && session && last?.session !== session && !signInOf(session) && !likes.has(session)
				? api.readSessionBinding(session.signal, 'fallback').then((value) => checkedBinding(session, value), () => undefined) : undefined;
			if (session) {
				if (!signInOf(session) && !firstPending.has(session)) {
					firstPending.set(session, { account, earlier: likes.get(session) });
					const settled = () => firstPending.delete(session);
					void answer.then(settled, settled);
				}
				const first = last?.session !== session;
				question = last = { session, earlier: likes.get(session), fallback, signIn: checkedAtFirst(session) ?? (first ? answer.then(({ session_binding: its }) =>
					validSessionBinding(its) && (named.get(session) ?? its) === its ? its : undefined, (cause) => cause?.status === 401 ? undefined : fallback) : undefined) };
			}
			const { session_binding: its, ...choices } = await answer.catch((cause) => {
				// Once the list has failed, an independent likes check cannot prove who opened the page.
				if (last === question && question?.earlier) last = { ...question, unconfirmed: question.earlier, earlier: undefined };
				if (session && fallback && cause?.status !== 401) likes.set(session, fallback);
				throw cause;
			});
			if (session && validSessionBinding(its)) {
				if ((signInOf(session) ?? its) !== its) {
					await missedSignIn(session);
					throw new Error('Account changed');
				}
				named.set(session, its);
				if (last === question) last = { session, earlier: question?.earlier, signIn: signInOf(session) };
			}
			return choices;
		},
		/**
		 * Call it at the press. It waits for the answer to the first question, which went out when the page opened. An answer to a later one, or to another
		 * store, can be of someone who came since. Without a name only an API from before the names takes the change.
		 */
		press(asker?: AccountSession) {
			const presser = bindPress(account, asker), session = heldAccountSession();
			const question: Question | undefined = last?.session === session ? last : session && { session, signIn: checkedAtFirst(session) };
			const check = session && likes.get(session), known = session && signInOf(session);
			const pending = session && firstPending.get(session);
			const [generation, binding] = session ? [] : storageOwner();
			// A menu that just settled a switch can ask now. Never borrow a list that starts while the press waits.
			const initial = presser.fresh && session && !check && !question?.signIn
				? new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: session } }).readSessionBinding(session.signal).catch(() => undefined)
				: undefined;
			return {
				...presser,
				retryList: !!check && !!session && !checkedAtFirst(session),
				async send(change: (api: ApiClient, named?: Named) => Promise<unknown>) {
					let name = question && (checkedAtFirst(question.session) ?? await question.earlier ?? await question.signIn ?? await initial);
					// A later check can confirm the original read, but cannot identify an otherwise unknown page.
					if (!name && check && !question?.unconfirmed && (known || question?.fallback)) {
						const confirmed = await check;
						if (confirmed && (confirmed === known || confirmed === await question?.fallback)) name = confirmed;
					}
					// Only a check already underway before the other store started can identify this press.
					const prior = pending?.earlier && pending.earlier === question?.earlier && await pending.earlier === name;
					await presser.send(async (api, owner) => {
						const signIn = pending && pending.account !== account && !prior ? undefined : question?.session === owner ? name
							: !session && generation === owner.generation && binding !== over && validSessionBinding(binding) ? binding : undefined;
						// Another answer may have identified the page while this change was queued.
						checkedBinding(owner, signIn);
						if (conflicts.has(owner)) {
							await missedSignIn(owner);
							throw new ChoiceConflict('Account changed');
						}
						try {
							await change(api, signIn ? { [SESSION_BINDING_HEADER]: signIn } : undefined);
						} catch (cause) {
							if (refused(cause) && owner.isCurrent()) {
								if (signIn) await missedSignIn(owner);
								else {
									// An unconfirmed check can still reveal a switch, never authorize a retry.
									const prior = await question?.unconfirmed;
									if (prior) {
										const current = await api.readSessionBinding(owner.signal, 'fallback').catch(() => undefined);
										if (current && current !== prior) {
											await missedSignIn(owner);
											throw new ChoiceConflict('Account changed');
										}
									}
									cause.needsReload = true;
									if (last?.session !== owner || last === question) startOver();
								}
							}
							throw cause;
						}
					});
				}
			};
		}
	};
}
