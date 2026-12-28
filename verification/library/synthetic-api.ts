import type { BrowserContext, Request, Route } from './playwright.ts';
import { PRIVATE_MUSIC } from '../../e2e/helpers/private-music-journey.js';
import type { AccountId, FaultMode, JourneyMap, SyntheticAccount, WriteEvent } from './model.ts';

const COOKIE_NAME = 'sid';
const SESSION_BINDING_HEADER = 'x-nntune-session-binding';
const CREATED_AT = 1_700_000_000;

export interface SyntheticApiHandle {
	readonly writes: readonly WriteEvent[];
	readonly unexpectedRequests: readonly string[];
	readonly likedIdsFor: (accountId: AccountId) => string[];
}

function readAccountCookie(cookieHeader: string | null): AccountId | undefined {
	if (!cookieHeader) return undefined;
	for (const pair of cookieHeader.split(';')) {
		const trimmed = pair.trim();
		if (!trimmed.startsWith(`${COOKIE_NAME}=`)) continue;
		const value = trimmed.slice(COOKIE_NAME.length + 1);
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
	return [...own];
}

export async function wireSyntheticLibraryApi(
	context: BrowserContext,
	origin: string,
	map: JourneyMap,
	fault: FaultMode = { kind: 'none' }
): Promise<SyntheticApiHandle> {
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
	const writes: WriteEvent[] = [];
	const unexpectedRequests: string[] = [];

	const reject = (route: Route, request: Request) => {
		const url = new URL(request.url());
		unexpectedRequests.push(`${request.method()} ${url.origin === origin ? url.pathname : url.href}`);
		return route.abort();
	};

	await context.route('**/*', async (route) => {
		const request = route.request();
		const { origin: requestOrigin, pathname } = new URL(request.url());
		const method = request.method();

		if (requestOrigin !== origin || request.resourceType() === 'media') {
			return reject(route, request);
		}
		if (!pathname.startsWith('/api/') && !pathname.startsWith('/v1/')) {
			return method === 'GET' ? route.continue() : reject(route, request);
		}

		if (pathname === '/v1/auth/magic/finish' && method === 'POST') {
			const body = request.postDataJSON() as { token?: unknown } | null;
			const token = typeof body?.token === 'string' ? body.token : '';
			const account = byToken.get(token);
			if (!account) return route.fulfill({ status: 401, json: { code: 'invalid_token' } });
			return route.fulfill({
				headers: { 'set-cookie': `${COOKIE_NAME}=${account.id}; Path=/; HttpOnly; SameSite=Lax` },
				json: { ok: true, email: account.email }
			});
		}

		if (pathname === '/v1/session/logout' && method === 'POST') {
			return route.fulfill({
				headers: { 'set-cookie': `${COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0` },
				json: { ok: true }
			});
		}

		const accountId = readAccountCookie(await request.headerValue('cookie'));
		const account = accountId ? accounts.get(accountId) : undefined;
		if (!account) {
			return route.fulfill({ status: 401, json: { code: 'unauthorized' } });
		}

		if (method === 'POST' && pathname === '/v1/me/devices/sync') {
			return route.fulfill({ status: 404 });
		}

		if (method === 'GET') {
			if (pathname === PRIVATE_MUSIC.library.api) {
				return route.fulfill({
					headers: { [SESSION_BINDING_HEADER]: account.sessionBinding },
					json: tracks
				});
			}
			if (pathname === '/v1/me/likes/session') {
				return route.fulfill({ json: { session_binding: account.sessionBinding } });
			}
			if (pathname === '/v1/me/likes') {
				const items = visibleLikesFor(account.id, store, fault).map((targetId) => ({
					kind: 'track',
					target_id: targetId,
					created_at: CREATED_AT
				}));
				return route.fulfill({ json: { session_binding: account.sessionBinding, items } });
			}
			if (pathname === '/v1/me/taste/session') {
				const items = visibleLikesFor(account.id, store, fault).map((targetId) => ({
					kind: 'track',
					target_id: targetId,
					signal: 'love',
					until: null
				}));
				return route.fulfill({ json: { session_binding: account.sessionBinding, items } });
			}
			if (pathname === '/v1/me/playlists') {
				return route.fulfill({ json: { folders: [], playlists: [] } });
			}
			if (pathname === '/v1/me/library') {
				return route.fulfill({ json: { items: [] } });
			}
			if (pathname === '/v1/me/hidden') {
				return route.fulfill({ json: { tracks: [], artists: [] } });
			}
			if (pathname === '/v1/me/subscription') {
				return route.fulfill({ json: { state: 'active' } });
			}
			return route.fulfill({ status: 404 });
		}

		const likeMatch = /^\/v1\/me\/likes\/track\/([^/]+)$/.exec(pathname);
		if (likeMatch && (method === 'PUT' || method === 'DELETE')) {
			const targetId = decodeURIComponent(likeMatch[1]!);
			if (!knownTargets.has(targetId)) {
				return route.fulfill({ status: 404, json: { code: 'not_found' } });
			}
			const bindingMatched = (await request.headerValue(SESSION_BINDING_HEADER)) === account.sessionBinding;
			writes.push({ accountId: account.id, method, targetId, bindingMatched });
			if (!bindingMatched) {
				return route.fulfill({ status: 412, json: { code: 'session_binding_mismatch' } });
			}
			const accountLikes = store.get(account.id)!;
			if (method === 'PUT') {
				accountLikes.add(targetId);
				return route.fulfill({ json: { target_id: targetId, liked_at: CREATED_AT } });
			}
			accountLikes.delete(targetId);
			return route.fulfill({ json: { target_id: targetId, liked: false } });
		}

		return reject(route, request);
	});

	return {
		writes,
		unexpectedRequests,
		likedIdsFor: (accountId) => [...(store.get(accountId) ?? [])]
	};
}
