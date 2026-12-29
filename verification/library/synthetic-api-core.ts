import type { AccountId, FaultMode, JourneyMap, SyntheticAccount, WriteEvent } from './model.ts';

export const SYNTHETIC_SESSION_COOKIE = 'nntune_synthetic_session';
export const SESSION_BINDING_HEADER = 'x-nntune-session-binding';
const CREATED_AT = 1_700_000_000;

const OPTIONAL_SHELL_GET_404 = new Set([
	'/v1/me/settings',
	'/v1/me/devices',
	'/v1/me/track-requests'
]);

export interface SyntheticRequest {
	readonly url: string;
	readonly method: string;
	readonly resourceType: string;
	readonly cookieHeader: string | null;
	readonly bindingHeader: string | null;
	readonly jsonBody: unknown;
}

export type SyntheticAction =
	| { readonly action: 'continue' }
	| { readonly action: 'abort' }
	| {
		readonly action: 'fulfill';
		readonly status: number;
		readonly headers?: Record<string, string>;
		readonly json?: unknown;
	};

export interface SyntheticApiRouter {
	readonly writes: readonly WriteEvent[];
	readonly unexpectedRequests: readonly string[];
	readonly likedIdsFor: (accountId: AccountId) => string[];
	readonly handle: (request: SyntheticRequest) => SyntheticAction;
}

function readAccountCookie(cookieHeader: string | null): AccountId | undefined {
	if (!cookieHeader) return undefined;
	for (const pair of cookieHeader.split(';')) {
		const trimmed = pair.trim();
		if (!trimmed.startsWith(`${SYNTHETIC_SESSION_COOKIE}=`)) continue;
		const value = trimmed.slice(SYNTHETIC_SESSION_COOKIE.length + 1);
		if (value === 'member-a' || value === 'member-b') return value;
	}
	return undefined;
}

function visibleLikesFor(
	accountId: AccountId,
	store: ReadonlyMap<AccountId, Set<string>>,
	fault: FaultMode
): string[] {
	const own = new Set(store.get(accountId) ?? []);
	if (fault.kind === 'drop-like-on-reload' && accountId === fault.accountId) {
		own.delete(fault.trackId);
	}
	if (
		fault.kind === 'leak-like-to-account' &&
		accountId === fault.targetAccountId &&
		store.get(fault.sourceAccountId)?.has(fault.trackId)
	) {
		own.add(fault.trackId);
	}
	if (fault.kind === 'leak-control-track-to-account' && accountId === fault.targetAccountId) {
		own.add(fault.trackId);
	}
	return [...own];
}

export function createSyntheticLibraryRouter(
	origin: string,
	map: JourneyMap,
	fault: FaultMode = { kind: 'none' },
	libraryApiPath = '/api/library'
): SyntheticApiRouter {
	const accounts = new Map<AccountId, SyntheticAccount>([
		[map.accounts.a.id, map.accounts.a],
		[map.accounts.b.id, map.accounts.b]
	]);
	const byToken = new Map<string, SyntheticAccount>([
		[map.accounts.a.magicToken, map.accounts.a],
		[map.accounts.b.magicToken, map.accounts.b]
	]);
	const store = new Map<AccountId, Set<string>>([
		[map.accounts.a.id, new Set()],
		[map.accounts.b.id, new Set()]
	]);
	const tracks = [map.tracks.primary, map.tracks.control].map((track) => ({
		id: track.id,
		like_target_id: track.likeTargetId,
		title: track.title,
		artist: track.artist,
		duration_ms: track.durationMs
	}));
	const knownTargets = new Set(tracks.map((track) => track.like_target_id));
	const allowedGetPaths = new Set([
		libraryApiPath,
		'/v1/me/likes/session',
		'/v1/me/likes',
		'/v1/me/taste/session',
		'/v1/me/playlists',
		'/v1/me/playlist-folders',
		'/v1/me/library',
		'/v1/me/hidden',
		'/v1/me/subscription',
		'/v1/me/taste-exclusions',
		'/v1/releases',
		...OPTIONAL_SHELL_GET_404
	]);
	const writes: WriteEvent[] = [];
	const unexpectedRequests: string[] = [];

	const recordUnexpected = (method: string, url: URL, reason?: string) => {
		const target =
			url.origin === origin
				? url.pathname
				: url.origin !== 'null'
					? `${url.origin}${url.pathname}`
					: url.protocol;
		unexpectedRequests.push(reason ? `${method} ${target} [${reason}]` : `${method} ${target}`);
	};

	const handle = (request: SyntheticRequest): SyntheticAction => {
		const url = new URL(request.url);
		const { origin: requestOrigin, pathname } = url;
		const method = request.method;

		if (requestOrigin !== origin || request.resourceType === 'media') {
			recordUnexpected(method, url);
			return { action: 'abort' };
		}
		if (!pathname.startsWith('/api/') && !pathname.startsWith('/v1/')) {
			if (method === 'GET') return { action: 'continue' };
			recordUnexpected(method, url);
			return { action: 'abort' };
		}
		if (method === 'GET' && pathname === '/api/build') {
			return { action: 'continue' };
		}

		if (pathname === '/v1/auth/magic/finish' && method === 'POST') {
			const body = request.jsonBody as { token?: unknown } | null;
			const token = typeof body?.token === 'string' ? body.token : '';
			const account = byToken.get(token);
			if (!account) return { action: 'fulfill', status: 401, json: { code: 'invalid_token' } };
			if (fault.kind === 'drop-like-on-other-sign-in' && account.id === fault.triggerAccountId) {
				store.get(fault.victimAccountId)?.delete(fault.trackId);
			}
			return {
				action: 'fulfill',
				status: 200,
				headers: {
					'set-cookie': `${SYNTHETIC_SESSION_COOKIE}=${account.id}; Path=/; HttpOnly; SameSite=Lax`
				},
				json: { ok: true, email: account.email }
			};
		}

		if (pathname === '/v1/session/logout' && method === 'POST') {
			return {
				action: 'fulfill',
				status: 200,
				headers: {
					'set-cookie': `${SYNTHETIC_SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0`
				},
				json: { ok: true }
			};
		}

		const accountId = readAccountCookie(request.cookieHeader);
		const account = accountId ? accounts.get(accountId) : undefined;
		if (!account) {
			const knownUnauthProbe =
				(method === 'GET' && allowedGetPaths.has(pathname)) ||
				(method === 'POST' && pathname === '/v1/me/devices/sync');
			if (!knownUnauthProbe) {
				recordUnexpected(method, url);
			}
			return { action: 'fulfill', status: 401, json: { code: 'unauthorized' } };
		}

		if (method === 'POST' && pathname === '/v1/me/devices/sync') {
			return { action: 'fulfill', status: 404 };
		}

		if (method === 'GET') {
			if (pathname === libraryApiPath) {
				return {
					action: 'fulfill',
					status: 200,
					headers: { [SESSION_BINDING_HEADER]: account.sessionBinding },
					json: tracks
				};
			}
			if (pathname === '/v1/me/likes/session') {
				return { action: 'fulfill', status: 200, json: { session_binding: account.sessionBinding } };
			}
			if (pathname === '/v1/me/likes') {
				const items = visibleLikesFor(account.id, store, fault).map((targetId) => ({
					kind: 'track',
					target_id: targetId,
					created_at: CREATED_AT
				}));
				return { action: 'fulfill', status: 200, json: { session_binding: account.sessionBinding, items } };
			}
			if (pathname === '/v1/me/taste/session') {
				if (request.bindingHeader !== account.sessionBinding) {
					recordUnexpected(method, url, 'session_binding_mismatch');
					return { action: 'fulfill', status: 412, json: { code: 'session_binding_mismatch' } };
				}
				const items = visibleLikesFor(account.id, store, fault).map((targetId) => ({
					kind: 'track',
					target_id: targetId,
					signal: 'love',
					until: null
				}));
				return { action: 'fulfill', status: 200, json: { session_binding: account.sessionBinding, items } };
			}
			if (pathname === '/v1/me/playlists') {
				return { action: 'fulfill', status: 200, json: { folders: [], playlists: [] } };
			}
			if (pathname === '/v1/me/playlist-folders') {
				return { action: 'fulfill', status: 200, json: { folders: [] } };
			}
			if (pathname === '/v1/me/library') {
				return { action: 'fulfill', status: 200, json: { items: [] } };
			}
			if (pathname === '/v1/me/hidden') {
				return { action: 'fulfill', status: 200, json: { tracks: [], artists: [] } };
			}
			if (pathname === '/v1/me/subscription') {
				return { action: 'fulfill', status: 200, json: { state: 'active' } };
			}
			if (pathname === '/v1/me/taste-exclusions') {
				return { action: 'fulfill', status: 200, json: { items: [] } };
			}
			if (pathname === '/v1/releases') {
				return { action: 'fulfill', status: 200, json: [] };
			}
			if (OPTIONAL_SHELL_GET_404.has(pathname)) {
				return { action: 'fulfill', status: 404 };
			}
			recordUnexpected(method, url);
			return { action: 'fulfill', status: 404, json: { code: 'unexpected_api_read' } };
		}

		const likeMatch = /^\/v1\/me\/likes\/track\/([^/]+)$/.exec(pathname);
		if (likeMatch && (method === 'PUT' || method === 'DELETE')) {
			const targetId = decodeURIComponent(likeMatch[1]!);
			const bindingMatched = request.bindingHeader === account.sessionBinding;
			writes.push({ accountId: account.id, method, targetId, bindingMatched });
			if (!knownTargets.has(targetId)) {
				recordUnexpected(method, url);
				return { action: 'fulfill', status: 404, json: { code: 'not_found' } };
			}
			if (!bindingMatched) {
				return { action: 'fulfill', status: 412, json: { code: 'session_binding_mismatch' } };
			}
			const accountLikes = store.get(account.id)!;
			if (method === 'PUT') {
				accountLikes.add(targetId);
				return { action: 'fulfill', status: 200, json: { target_id: targetId, liked_at: CREATED_AT } };
			}
			accountLikes.delete(targetId);
			return { action: 'fulfill', status: 200, json: { target_id: targetId, liked: false } };
		}

		recordUnexpected(method, url);
		return { action: 'abort' };
	};

	return {
		writes,
		unexpectedRequests,
		likedIdsFor: (accountId) => [...(store.get(accountId) ?? [])],
		handle
	};
}
