/**
 * Typed fetch client for `workers/api`. The web app talks only to the API
 * worker — never directly to NNTP providers, Hyperdrive, R2 or KV.
 *
 * The request/response shapes here mirror the API worker's OpenAPI spec
 * (published by the backend cards); once codegen lands, the hand-written
 * types below are replaced by the generated client without changing call
 * sites, because all requests flow through {@link ApiClient}.
 */

import {
	captureAuthFence, runAuthMutation, SESSION_BINDING_HEADER, validSessionBinding, type AccountSession
} from '../auth-fence.js';
import type { PaywallModel } from '../billing/planLimit.js';
import { parseApiBaseUrl } from '../security/headers.js';
import { isJsonBodyTooLarge, readCappedJson } from './cappedJson.js';
import { ApiError, parseErrorBody } from './errors.js';
import { isMemberInviteCode } from './invites.js';
import { responseReference, showRequestReference } from '#lib/shell/toasts.js';
import type { SolveChallenge } from '../turnstile.js';

export { ApiError } from './errors.js';
export { isMemberInviteCode } from './invites.js';

export type FetchFn = typeof fetch;

/** Added to a browser play start that sent `client_pub`: the server's key and the piece protocol version. */
export type ProtectedStartReply = { serverPub: string; protocol: number };

/** The session reply's capability flag: true only when the account may use the protected player. */
export const protectedPlayerFlag = (data: unknown): boolean =>
	typeof data === 'object' && data !== null && 'protected_player' in data && data.protected_player === true;

/** The key and protocol a protected start answers with. The engine refuses a protocol it does not speak when the play opens. */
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
	/** Optional lifetime for requests owned by a mounted component. */
	signal?: AbortSignal;
	/** Cookie-only account work. Supply a binding only for contracts that require it. */
	session?: { owner: AccountSession; binding?: string };
	/** Solves a Turnstile challenge; defaults to the Cloudflare widget, loaded only when asked for. */
	solveChallenge?: SolveChallenge;
}

const widgetChallenge: SolveChallenge = (siteKey, action) =>
	import('../turnstile.js').then(({ solveChallenge }) => solveChallenge(siteKey, action));

const pageHidden = () => typeof document !== 'undefined' && document.visibilityState === 'hidden';

const PRESOLVE_BEFORE_END_MS = 90_000;

/** A solved play-start token stays usable for 300 s; drop it a little early. */
const CHALLENGE_TOKEN_MS = 240_000;

/** Documented re-auth code (S7): stale provider credential. */
export const PROVIDER_AUTH_EXPIRED_CODE = 'provider_auth_expired';

/** Documented re-key code (S7): stale indexer API key. Distinct from the
 * provider code: the web app names the API key (never the password) for it. */
export const INDEXER_AUTH_EXPIRED_CODE = 'indexer_auth_expired';

/**
 * Deadline for a single ApiClient request (headers + body). Hung auth
 * calls must abort instead of wedging login/signup spinners forever.
 * Well under the acceptance cap (10 fake minutes) and above the
 * still-pending probe (1s); fake-timer driven via `setTimeout` so vitest
 * controls it (unlike `AbortSignal.timeout`'s internal timer).
 */
export const API_REQUEST_TIMEOUT_MS = 30_000;

export interface MagicLinkResult {
	ok: true;
	/**
	 * Present on magic-link finish only: the signed-in account's own
	 * email, echoed back so the web app can show "Signed in as …" on the
	 * landing page (login-CSRF defense in depth).
	 */
	email?: string;
}

interface RegisterFinishResponse extends MagicLinkResult {
	private_listening?: true;
}

/** `POST /v1/auth/passkey/register/start` response (fixed shape, never an oracle). */
export interface RegisterStartResponse {
	challenge: string;
	user_id: string;
	rp_id: string;
}

/** `POST /v1/auth/passkey/login/start` response (empty allow-list by design). */
export interface LoginStartResponse {
	challenge: string;
	allow_credentials: unknown[];
	rp_id: string;
}

/** Typed shape failure for a malformed passkey-start success body. */
function passkeyStartShapeFailure(status: number): ApiError {
	const parsed = parseErrorBody(null, status);
	return new ApiError(status, 'request_failed', parsed.message, null, false);
}

export function isNonEmptyString(value: unknown): value is string {
	return typeof value === 'string' && value.length > 0;
}

/**
 * Guard the register-start success body before any ceremony can begin: the
 * body must be a plain object whose `challenge`, `user_id` and `rp_id` are
 * each a non-empty string. A malformed `challenge` would otherwise throw
 * inside base64url decoding mid-ceremony as a generic ceremony error instead
 * of a typed contract failure.
 */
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

/**
 * Guard the login-start (and session-reauth-start) success body the same way:
 * a plain object whose `challenge` and `rp_id` are each a non-empty string.
 * The server-provided `allow_credentials` list passes through untouched.
 */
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

/**
 * Inputs for the passkey finish calls. Pages pass camelCase fields and the
 * builders below emit the snake_case wire body the Worker parses
 * (`deny_unknown_fields`), so a renamed field fails type-checking in the
 * page and the fixture test in the client — never silently in production.
 * Wire shapes are pinned by `api-web-contract.json`.
 */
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

/**
 * Inputs for native-REST credential issuance. Pages pass camelCase fields
 * and the builder emits the snake_case wire body the Worker parses
 * (`deny_unknown_fields`). Wire shapes are pinned by
 * `api-web-contract.json`.
 */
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

/**
 * The one and only time the plaintext secret exists outside the client's
 * hands: this 201 body. Callers must display it once and never store it.
 */
export interface MintedCredential {
	id: string;
	secret: string;
	key_prefix: string;
	scopes: string[];
	expires_at: number;
}

/** One listed credential: routing and lifecycle facts only, never a secret. */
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
// Account IDs are minted from 16 random bytes in unpadded base64url.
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
// Match the invite-tree route's ledger key bounds without rewriting the ID.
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

// Missing-track requests (`docs/track-requests.md`). Every route answers the
// plain 404 while the Worker's `TRACK_REQUESTS_ENABLED` switch is off.
const ME_TRACK_REQUESTS = '/v1/me/track-requests';
const TRACK_REQUESTS = '/v1/track-requests';
const ADMIN_TRACK_REQUESTS = '/v1/admin/track-requests';
const ADMIN_PLAN_FEATURES = '/v1/admin/plan-features';
const ADMIN_TRACK_REQUEST_USAGE = '/v1/admin/track-request-usage';
const ADMIN_API_PLAYBACK = '/v1/admin/api-playback';
/** The switch for requiring approval, and the members whose API keys it would stop (or has approved). */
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
/** One pattern the log-only detector found in a member's last week of plays. */
export type RippingFinding = { pattern: string; detail: string };
/** `strong` is round-the-clock or all-day listening, or two patterns at once. The detector acts on nothing. */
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
/** The stored quota that grants a plan unlimited requests. */
export const TRACK_REQUEST_QUOTA_UNLIMITED = -1;
export const TRACK_REQUEST_QUERY_BOUNDS = [3, 100] as const;
/**
 * The Worker's search rule: 3–100 characters after trimming, no control
 * characters, and a run of 3 letters or digits (the trigram index needs one).
 */
export function isTrackRequestQuery(query: string): boolean {
	const text = query.trim();
	const length = [...text].length;
	return length >= TRACK_REQUEST_QUERY_BOUNDS[0] && length <= TRACK_REQUEST_QUERY_BOUNDS[1] &&
		!/\p{Cc}/u.test(text) && /[\p{Alphabetic}\p{N}]{3}/u.test(text);
}
const FULFILMENT_STATES = ['queued', 'matching', 'needs_review', 'fetching', 'pulling', 'ingesting', 'failed', 'playable'] as const;
type FulfilmentState = (typeof FULFILMENT_STATES)[number];
export type RequestFulfilment = { state: FulfilmentState; reason: string | null; retry_version: number | null };
const REQUEST_PROGRESS = ['queued', 'fetching', 'ready', 'not_found'] as const;
/** The member's plain view of a request; it never names the music source. */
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
};
/** `limit` and `remaining` are null for admins, who have no monthly cap. */
export type TrackRequestQuota = { limit: number | null; used: number; remaining: number | null; resets_at: number };
/** `binding` is the session the summary was read under; the request write must echo it. */
export type TrackRequestSummary = { eligible: boolean; quota: TrackRequestQuota | null; requests: TrackRequest[]; binding: string };
export type TrackRequestState = {
	available: boolean;
	request_id: string | null;
	request_status: TrackRequestStatus | null;
	/** The caller backs an open request. */
	supporting: boolean;
	/** Someone's request for it is open. */
	open_request: boolean;
	/** How many members asked for it; absent when the API does not say. */
	requesters?: number;
};
export type TrackRequestReleaseHit = { mbid: string; title: string; artist_name: string | null; year: number | null };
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
/** Admin queue rows carry the revision a status write echoes. */
export type AdminTrackRequest = TrackRequest & { revision: number };
/** `revision` is 0 for an untouched plan; a plan write echoes the one it was shown. */
export type PlanTrackRequestFeature = { plan_id: string; enabled: boolean; monthly_quota: number | null; updated_at: number; revision: number };
/** One member's spend in their current quota window `[period_start, period_end)`; `limit` is null when unlimited. */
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
	const { id, kind, mbid, title, artist_name, status, created_at, resolved_at, supporters, fulfilment, progress } = row;
	const request: TrackRequest = { id, kind, mbid, title, artist_name, status, created_at, resolved_at, supporters };
	if (progress && REQUEST_PROGRESS.includes(progress)) request.progress = progress;
	if (!fulfilment || !FULFILMENT_STATES.includes(fulfilment.state) ||
		(fulfilment.retry_version !== null && !isCount(fulfilment.retry_version))) return request;
	return { ...request, fulfilment: {
		state: fulfilment.state, retry_version: fulfilment.retry_version,
		reason: typeof fulfilment.reason === 'string' && /^[a-z_]{1,64}$/.test(fulfilment.reason) ? fulfilment.reason : null
	} };
}

function toAdminTrackRequest(value: unknown): AdminTrackRequest | null {
	const row = toTrackRequest(value), revision = (value as { revision?: unknown } | null)?.revision;
	return row && isCount(revision) ? { ...row, revision } : null;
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

/**
 * The Worker omits every field but `available` for a target with no state.
 * `request_id`/`request_status` are the caller's own newest request (open
 * first), so `supporting` holds exactly when that request is open.
 */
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
	if (row == null || !isTrackRequestMbid(row.mbid) || !isText(row.title) || !isNullableText(row.artist_name) ||
		(row.year !== null && !isSmallInt(row.year))) return null;
	return { mbid: row.mbid, title: row.title, artist_name: row.artist_name, year: row.year };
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
		(method === 'PUT' && /^\/v1\/admin\/(?:track-requests\/[^/]+|plan-features\/[^/]+\/track_requests)$/.test(route));
}

export const STREAMING_QUALITIES = ['auto', 'lossless', 'data_saver'] as const;
export const GENDERS = ['woman', 'man', 'non_binary', 'something_else', 'prefer_not_to_say'] as const;
export type StreamingQuality = (typeof STREAMING_QUALITIES)[number];
export type Gender = (typeof GENDERS)[number];

/** Everything a member keeps in their settings. Dates are `YYYY-MM-DD`, countries ISO 3166-1 alpha-2. */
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
	/** Keep playing similar songs when the queue runs out. */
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

function toLibraryItems(body: unknown): MemberLibraryItem[] {
	const items = (body as { items?: unknown } | null)?.items;
	if (!Array.isArray(items)) throw new Error('Invalid member library');
	return items.map(toLibraryItem);
}

const libraryRoute = (kind: MemberLibraryKind, id: string) => `/v1/me/library/${kind}/${encodeURIComponent(id)}`;

export type HiddenTrack = { id: string; title: string; artist: string };
export type HiddenArtist = { id: string; name: string };
export type HiddenList = { tracks: HiddenTrack[]; artists: HiddenArtist[] };

export const DEFAULT_MEMBER_SETTINGS: MemberSettings = {
	show_unavailable: true, tailored_recommendations: true, streaming_quality: 'auto', mono_audio: false,
	country: null, birthday: null, gender: null, email_news: false, email_new_music: false, autoplay: true
};

export type TasteKind = 'track' | 'playlist';
export interface TasteExclusion { kind: TasteKind; target_id: string; created_at: number }

// The API sends every field; one missing from an older deploy keeps its default.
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
	/** Play-start challenge state: the pass an earlier challenge earned, and a token solved ahead of time. */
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
		return this.request<T>(path, { method: 'GET', headers, signal });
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

	async writeBrowserPlayback(body: { session_id: string } & ({ track_id: string; play_id?: string; auto_advance?: boolean; client_pub?: string } | { enabled: boolean }), signal: AbortSignal) {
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

	/**
	 * A play start owes a Turnstile challenge only while the admin switch is
	 * on. Send what we hold (a token solved ahead of time, or the pass an
	 * earlier one earned); if the API still asks, solve once and retry.
	 */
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

	/** Keep the pass from a start reply, start solving the next challenge when asked, and hide the field from callers. */
	private noteChallenge<R extends { data: unknown }>(reply: R): R {
		const { data } = reply;
		if (typeof data !== 'object' || data === null || !('turnstile' in data)) return reply;
		const { turnstile, ...rest } = data as { turnstile?: { pass?: unknown; due?: unknown; site_key?: unknown } } & Record<string, unknown>;
		if (typeof turnstile?.pass === 'string') this.playPass = turnstile.pass;
		if (turnstile?.due === true && typeof turnstile.site_key === 'string') {
			// A token lives 300 s: solve it about a minute before the track ends, not at the boundary.
			const duration = (rest as { durationMs?: unknown }).durationMs;
			const ahead = typeof duration === 'number' ? Math.max(0, duration - PRESOLVE_BEFORE_END_MS) : 0;
			setTimeout(() => this.presolve(turnstile.site_key as string), ahead);
		}
		return { ...reply, data: rest };
	}

	/** Solve the next challenge while the page is visible, so it never lands at a track boundary. */
	private presolve(siteKey: string): void {
		if (this.presolving || this.playToken || pageHidden()) return;
		this.presolving = true;
		this.solveChallenge(siteKey, 'play')
			.then((value) => { this.playToken = { value, at: Date.now() }; })
			.catch(() => undefined)
			.finally(() => { this.presolving = false; });
	}

	/**
	 * One sealed 10 second piece of a protected play. The refusals the player acts on come back
	 * as values; anything else throws.
	 */
	async fetchPlayPiece(trackId: string, tabId: string, playId: string, n: number, signal: AbortSignal): Promise<PlayPiece> {
		if (this.baseUrl) throw new Error('Protected playback requires a same-origin session');
		if (!Number.isInteger(n) || n < 0 || n > 999_999) throw new RangeError('Invalid piece number');
		const path = `/v1/plays/pieces/${[trackId, tabId, playId].map(encodeURIComponent).join('/')}/${n}`;
		try {
			const { data } = await this.requestWithStatus<Blob>(path, { method: 'GET', signal }, { binary: true });
			return { kind: 'piece', bytes: await data.arrayBuffer() };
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
			method: 'DELETE', headers: { ...headers, 'content-type': 'application/json' }, body: JSON.stringify(body)
		});
	}

	async getMemberSettings(signal?: AbortSignal): Promise<MemberSettings> {
		return memberSettings(await this.get<unknown>('/v1/me/settings', undefined, signal));
	}

	async putMemberSettings(patch: Partial<MemberSettings>): Promise<MemberSettings> {
		return memberSettings(await this.put<unknown>('/v1/me/settings', patch));
	}

	async getTasteExclusions(signal?: AbortSignal): Promise<TasteExclusion[]> {
		const { items } = await this.get<{ items?: unknown[] }>('/v1/me/taste-exclusions', undefined, signal);
		if (!Array.isArray(items)) throw new Error('Invalid taste exclusions');
		return items as TasteExclusion[];
	}

	/** Puts a track or playlist out of (`on`) or back into the member's taste profile. */
	async setTasteExclusion(kind: TasteKind, targetId: string, on: boolean): Promise<void> {
		const body = { kind, target_id: targetId };
		await (on ? this.put('/v1/me/taste-exclusions', body) : this.delete('/v1/me/taste-exclusions', undefined, body));
	}

	/** A zip copy of the member's account data. Nothing is deleted. */
	async exportMyData(signal?: AbortSignal): Promise<{ blob: Blob; filename: string }> {
		const { data, headers } = await this.requestWithStatus<Blob>('/v1/me/export', { method: 'POST', signal }, { binary: true });
		return { blob: data, filename: attachmentName(headers.get('content-disposition')) };
	}

	/** The member's saved albums, followed artists and saved playlists, newest saved first. */
	async getMemberLibrary(signal?: AbortSignal): Promise<MemberLibraryItem[]> {
		return toLibraryItems(await this.get<unknown>('/v1/me/library', undefined, signal));
	}

	async putMemberLibraryItem(kind: MemberLibraryKind, id: string, item: MemberLibraryWrite): Promise<MemberLibraryItem> {
		return toLibraryItem(await this.put<unknown>(libraryRoute(kind, id), item));
	}

	async deleteMemberLibraryItem(kind: MemberLibraryKind, id: string): Promise<void> {
		await this.delete<unknown>(libraryRoute(kind, id));
	}

	async pinMemberLibraryItem(kind: MemberLibraryKind, id: string, pinned: boolean): Promise<MemberLibraryItem> {
		return toLibraryItem(await this.put<unknown>(`${libraryRoute(kind, id)}/pin`, { pinned }));
	}

	/** Adds the items the account does not have yet and returns the full list. */
	async importMemberLibrary(items: (MemberLibraryWrite & Pick<MemberLibraryItem, 'kind' | 'id' | 'saved_at'>)[]): Promise<MemberLibraryItem[]> {
		return toLibraryItems(await this.post<unknown>('/v1/me/library/import', { items }));
	}

	/** The member's hidden songs and blocked artists. */
	async getHidden(signal?: AbortSignal): Promise<HiddenList> {
		return this.get<HiddenList>('/v1/me/hidden', undefined, signal);
	}

	/** Hide a song (`track`, with the labels the manage list shows) or block an artist. */
	async hide(item: { kind: 'track'; id: string; title: string; artist: string } | { kind: 'artist'; id: string; name: string }): Promise<void> {
		await (item.kind === 'track'
			? this.put<unknown>(`/v1/me/hidden/tracks/${item.id}`, { title: item.title, artist: item.artist })
			: this.put<unknown>(`/v1/me/hidden/artists/${item.id}`, { name: item.name }));
	}

	async unhide(kind: 'track' | 'artist', id: string): Promise<void> {
		await this.delete<unknown>(`/v1/me/hidden/${kind}s/${id}`);
	}

	/**
	 * Request an email magic link. Always resolves the same way for unknown
	 * and known addresses (the API never reveals which emails exist).
	 */
	async requestMagicLink(email: string, signal?: AbortSignal): Promise<MagicLinkResult> {
		return this.withSigninChallenge((turnstile_token) =>
			this.postWithSignal<MagicLinkResult>('/v1/auth/magic/start', { email, turnstile_token }, signal));
	}

	/**
	 * Run a sign-in start. While the admin switch is on the API answers
	 * `turnstile_required` with its site key; solve the challenge and send
	 * the same request again with the token. With the switch off this is
	 * one plain request.
	 */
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

	/** Redeem an emailed magic-link token (the `/auth/magic` page). */
	async finishMagicLink(token: string): Promise<MagicLinkResult> {
		return this.post<MagicLinkResult>('/v1/auth/magic/finish', { token });
	}

	/**
	 * Sign out of the current session. The server revokes the session and
	 * clears the HttpOnly cookie; the caller also drops its display-only
	 * identity label (see `signed-in-email.ts`). Used by the `/auth/magic`
	 * error state so a session-swapped user can sign out and redeem the
	 * other account's link — the server's magic-finish rejection stays a
	 * generic 401 either way.
	 */
	async logout(): Promise<void> {
		await this.post<unknown>('/v1/session/logout', {});
	}

	/** Bind the user confirmation to the browser's current auth generation. */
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

	/** The Worker enforces admin role, Origin and fresh-session checks on every write. */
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

	/** Issue a single invite. The code is returned once; never retry or persist it. */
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

	/** Issue an atomic batch. Do not retry, even when the response is lost. */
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

	/** Bodyless, once-only dispatch; the Worker owns the authorization and audited write. */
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

	/** The Worker enforces admin role, Origin and fresh-session checks. Do not retry. */
	async writeInvitePolicy(key: InvitePolicyKey, value: number, signal: AbortSignal): Promise<number> {
		const { data, status } = await this.requestWithStatus<{ key?: unknown; value?: unknown } | null>(
			`${ADMIN_SETTINGS}/${key}`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ value }) }
		);
		if (status !== 200 || data?.key !== key || data.value !== value || !isInvitePolicyValue(key, data.value))
			throw invalidAdminSettings(status);
		return data.value;
	}

	/** Read only the browser member's current aggregate snapshot. */
	async readMemberInvites(signal: AbortSignal): Promise<MemberInviteSummary> {
		const { data, status } = await this.requestWithStatus<unknown>(
			MEMBER_INVITES, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		if (status !== 200 || !isMemberInviteSummary(data))
			throw new ApiError(status, 'request_failed', 'Invalid invite summary response', null, false);
		return data;
	}

	/** Read one private history page in the browser session. The cursor is opaque. */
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

	/** Spend one invite from the browser session's current window. Do not retry automatically. */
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

	/** The current session's binding, read side-effect free before any bound track-request call. */
	async readSessionBinding(signal: AbortSignal): Promise<string> {
		const { data, status } = await this.requestWithStatus<{ session_binding?: unknown } | null>(
			'/v1/me/likes/session', { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		if (status !== 200 || !validSessionBinding(data?.session_binding)) throw invalidTrackRequests(status);
		return data.session_binding;
	}

	/** Eligibility, this month's quota and the browser member's own requests. */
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

	/** Search mirror releases by title or artist. */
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

	/** One release with each track's availability and request state for the caller. */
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

	/**
	 * Request a recording or release, or join its open request. Never retry: a join spends quota.
	 * Needs the session binding on the client; a replaced session answers 412.
	 */
	async createTrackRequest(kind: TrackRequestKind, mbid: string, signal: AbortSignal): Promise<CreatedTrackRequest> {
		if (!isKind(kind) || !isTrackRequestMbid(mbid)) throw new TypeError('Invalid track request target');
		const { data, status } = await this.requestWithStatus<Partial<CreatedTrackRequest> | null>(
			TRACK_REQUESTS, { method: 'POST', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ kind, mbid }) }
		);
		const outcome = data?.outcome;
		if (!isTrackRequestId(data?.id) || (status === 201 ? outcome !== 'created'
			: status !== 200 || (outcome !== 'joined' && outcome !== 'already_requested')) ||
			data.kind !== kind || data.mbid !== mbid.toLowerCase() || !isText(data.title) || !isNullableText(data.artist_name))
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

	/** The admin queue (open first, most supported first) and the session binding its writes must echo. */
	async readAdminTrackRequests(signal: AbortSignal): Promise<{ requests: AdminTrackRequest[]; binding: string }> {
		const { data, status } = await this.requestWithStatus<{ requests?: unknown; session_binding?: unknown } | null>(
			ADMIN_TRACK_REQUESTS, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const rows = toTrackRequestList(data?.requests, 200, toAdminTrackRequest);
		const binding = data?.session_binding;
		if (status !== 200 || !rows || !validSessionBinding(binding)) throw invalidTrackRequests(status);
		return { requests: rows, binding };
	}

	/**
	 * Audited admin write from the status and revision of the row the page shows; a changed row answers 409.
	 * The Worker enforces role, Origin, fresh session and the queue read's session binding. Do not retry.
	 */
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

	/** Every plan's `track_requests` switch and monthly quota, and the session binding they were read under. */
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

	/** Read-only: what one member has spent in their current quota window. A member id nobody holds answers 422 (404 is the hidden admin namespace). */
	async readAdminTrackRequestUsage(userId: string, signal: AbortSignal): Promise<TrackRequestUsage> {
		if (!isTrackRequestId(userId)) throw new TypeError('Invalid member id');
		const { data, status } = await this.requestWithStatus<Record<string, unknown> | null>(
			`${ADMIN_TRACK_REQUEST_USAGE}/${userId}`, { method: 'GET', cache: 'no-store', redirect: 'error', signal }
		);
		const { used, limit, period_start: start, period_end: end } = data ?? {};
		if (status !== 200 || data?.user_id !== userId || !isCount(used) || (limit !== null && !isCount(limit)) ||
			!isEpoch(start) || !isEpoch(end) || end <= start)
			throw invalidTrackRequests(status);
		return { user_id: userId, used, limit, period_start: start, period_end: end };
	}

	/** Admin read: the approval switch, the holders (at most 200, unapproved first) and the totals. No key material. */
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

	/** Admin read: whether the log-only detector records, and the members whose last week shows a pattern (at most 200). */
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

	/** Turns detector recording on or off through the audited settings write. Do not retry. */
	async setRippingDetector(on: boolean, signal: AbortSignal): Promise<boolean> {
		const { data, status } = await this.requestWithStatus<{ key?: unknown; value?: unknown } | null>(
			`${ADMIN_SETTINGS}/ripping_detector`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ value: on ? 1 : 0 }) }
		);
		if (status !== 200 || data?.key !== 'ripping_detector' || data.value !== (on ? 1 : 0)) throw invalidRipping(status);
		return on;
	}

	/** Audited and idempotent admin write for one member. An unknown member answers 422 (404 is the hidden admin namespace). Do not retry. */
	async setApiPlaybackApproval(userId: string, approved: boolean, signal: AbortSignal): Promise<boolean> {
		if (!isMemberId(userId) || typeof approved !== 'boolean') throw new TypeError('Invalid API playback approval');
		const { data, status } = await this.requestWithStatus<Record<string, unknown> | null>(
			`${ADMIN_API_PLAYBACK}/${userId}`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ approved }) }
		);
		if (status !== 200 || data?.user_id !== userId || data.approved !== approved) throw invalidApiPlayback(status);
		return approved;
	}

	/** Turns the approval requirement on or off through the audited settings write. Do not retry. */
	async setApiPlaybackSwitch(on: boolean, signal: AbortSignal): Promise<boolean> {
		const { data, status } = await this.requestWithStatus<{ key?: unknown; value?: unknown } | null>(
			`${ADMIN_SETTINGS}/api_playback_approval_required`, { method: 'PUT', cache: 'no-store', redirect: 'error', signal,
				headers: { 'content-type': 'application/json' }, body: JSON.stringify({ value: on ? 1 : 0 }) }
		);
		if (status !== 200 || data?.key !== 'api_playback_approval_required' || data.value !== (on ? 1 : 0))
			throw invalidApiPlayback(status);
		return on;
	}

	/**
	 * Audited admin write for one paid plan from the revision the page shows, under the queue read's session binding.
	 * A changed plan answers 409; the free plan is refused server-side. Do not retry.
	 */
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

	/**
	 * Mint a native-REST bearer credential. Session-authenticated with a
	 * fresh-session step-up; the 201 body carries the one-time secret, so
	 * callers display it once and never store it.
	 */
	async mintCredential(input: CredentialsMintInput): Promise<MintedCredential> {
		return this.post<MintedCredential>('/v1/credentials', toCredentialsMintBody(input));
	}

	/** List the account's native-REST credentials (lifecycle facts, no secrets). */
	async listCredentials(): Promise<CredentialsList> {
		return this.get<CredentialsList>('/v1/credentials');
	}

	/** Revoke one native-REST credential by id (owner-scoped, idempotent). */
	async revokeCredential(id: string): Promise<{ ok: true }> {
		return this.request<{ ok: true }>(`/v1/credentials/${encodeURIComponent(id)}`, {
			method: 'DELETE'
		});
	}

	/**
	 * Start passkey enrollment; the API also mails the inbox-proof code. The
	 * success body is shape-checked before it returns so a malformed
	 * `challenge` surfaces as a typed `ApiError`, never a mid-ceremony throw.
	 * Neither registration endpoint may forward its credential-bearing POST.
	 */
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

	/** Finish passkey enrollment with the attestation + emailed code. */
	async registerFinish(input: RegisterFinishInput, signal?: AbortSignal): Promise<RegisterFinishResponse> {
		return this.request<RegisterFinishResponse>('/v1/auth/passkey/register/finish', {
			method: 'POST',
			redirect: 'error',
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify(toRegisterFinishBody(input)),
			signal
		});
	}

	/**
	 * Start passkey login for an email (empty allow-list response). The
	 * success body is shape-checked before it returns, as in `registerStart`.
	 */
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

	/** Finish passkey login with the assertion. */
	async loginFinish(input: LoginFinishInput, signal?: AbortSignal): Promise<MagicLinkResult> {
		return this.postWithSignal<MagicLinkResult>(
			'/v1/auth/passkey/login/finish',
			toLoginFinishBody(input),
			signal
		);
	}

	/**
	 * Start a passkey proof bound to the currently authenticated session. The
	 * success body carries the login-start shape and is checked the same way.
	 */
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

	/** Complete proof-bound reauthentication without affecting ordinary login. */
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
		{ expected, statusOnly, binary }: { expected?: string; statusOnly?: (status: number) => boolean; binary?: boolean } = {}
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

		// Per-request deadline: abort hung fetches AND stalled body reads so
		// auth spinners always settle. The timer is cleared on settle so
		// fast requests never wait for it and later requests are unaffected.
		const controller = new AbortController();
		const bodyDeadline = new AbortController();
		const callerSignal = init.signal ?? this.signal;
		// A same-binding refresh must wait for an already-dispatched preference
		// write, including after a failed logout. Retirement still refuses its result.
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
			controller.abort(new DOMException(`request timed out after ${API_REQUEST_TIMEOUT_MS}ms`, 'TimeoutError'));
			bodyDeadline.abort(controller.signal.reason);
		}, API_REQUEST_TIMEOUT_MS);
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
			// The caller can time out while the mutation fence still holds until dispatch settles.
			const pending = init.method === 'POST' && COOKIE_MUTATIONS.has(route)
				? runAuthMutation(signal, dispatch, intent) : dispatch();
			const response = await Promise.race([aborted, pending]);
			// A transport may ignore abort; refuse its response before touching the body.
			assertCurrent();
			requestId = responseReference(response.headers);
			if (!response.ok) {
				// A known denial must clear private rows without waiting for its body.
				if (statusOnly?.(response.status)) {
					void response.body?.cancel().catch(() => undefined);
					const { code, message } = parseErrorBody(null, response.status);
					throw new ApiError(response.status, code, message, null, false);
				}
				// The limit parser loads only for a limit response, in parallel with the body read.
				const limits = response.status === 402 || response.status === 429
					? import('../billing/planLimit.js').catch(() => null) : null;
				// Read once (capped at 1 MiB) so the paywall and typed error
				// share the structured contract.
				let body: unknown = null;
				try {
					body = await Promise.race([aborted, readCappedJson(response, bodyDeadline.signal)]);
				} catch (error) {
					if (session) assertCurrent();
					// Invite reads must not lose a known denial and retain private rows.
					if (timedOut && !(init.method === 'GET' &&
						[MEMBER_INVITES, `${MEMBER_INVITES}/history`].includes(route) &&
						[401, 403, 404, 409].includes(response.status))) throw this.timeoutError();
					// An over-cap error body is never parsed: the generic
					// status fallback applies, never retryable (an over-cap
					// body does not become acceptable on retry), with no
					// paywall model emitted.
					if (isJsonBodyTooLarge(error)) {
						const parsed = parseErrorBody(null, response.status);
						throw new ApiError(response.status, parsed.code, parsed.message, null, false);
					}
					/* non-JSON error body: use status-based defaults */
				}
				assertCurrent();
				requestId ??= responseReference(response.headers, body);
				const parsed = parseErrorBody(body, response.status);
				// The member track-request throttle is the same on every plan: the page says to wait, no upgrade prompt.
				const throttled = response.status === 429 && /^\/v1\/(?:me\/)?track-requests(?:\/|$)/.test(route);
				const paywall = throttled || !limits ? null : (await limits)?.paywallFromResponse({ status: response.status, headers: response.headers, body }) ?? null;
				if (limits) assertCurrent();
				const failure = new ApiError(response.status, parsed.code, parsed.message, paywall, parsed.retryable);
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
				const data = (await Promise.race([aborted, binary ? response.blob() : readCappedJson(response, bodyDeadline.signal)])) as T;
				assertCurrent();
				return { data, status: response.status, headers: response.headers };
			} catch (error) {
				if (session) assertCurrent();
				if (timedOut) throw this.timeoutError();
				// An over-cap 2xx never parses: surface the typed error, never
				// a bare SyntaxError, never retryable, never a paywall, and
				// never leaking body bytes (generic status message).
				if (isJsonBodyTooLarge(error)) {
					const parsed = parseErrorBody(null, response.status);
					throw new ApiError(response.status, parsed.code, parsed.message, null, false);
				}
				// A 2xx whose body is not JSON is a backend contract violation,
				// not a usable result: surface the typed error, never a bare
				// SyntaxError. Same generic fallback as undecodable error
				// bodies, but never retryable and never a paywall. Only decode
				// failures are rewrapped: transport errors (TypeError/AbortError
				// from a mid-body stream failure) rethrow untouched so they stay
				// distinguishable and retryable.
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
			// Only the deadline maps to the typed timeout error: caller
			// aborts and network failures rethrow untouched.
			if (timedOut) throw this.timeoutError();
			throw error;
		} finally {
			clearTimeout(timer);
			callerSignal?.removeEventListener('abort', onCallerAbort);
			retirement?.removeEventListener('abort', onRetire);
		}
	}

	/**
	 * Typed deadline failure: retryable (transient), never a paywall or an
	 * auth/plan classification. Status 504 keeps `retryableFromStatus`
	 * consistent for any caller that derives policy from status.
	 */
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
