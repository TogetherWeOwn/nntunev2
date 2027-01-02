import { captureAuthFence, KEEPS_UNSENT, SESSION_BINDING_HEADER, type AccountSession } from '../auth-fence.js';
import { clearToasts } from '../shell/toasts.js';
import { readSession, validBinding } from './session-verification.js';
import {
	clearSnapshot,
	establishVerifiedLibraryScope,
	hasUnsent,
	LIBRARY_AUTH_TRANSITION_KEY,
	libraryScopeBinding,
	loadSnapshot,
	ownerInDoubt,
	saveSnapshot,
	scopeLibraryStorage,
	toLibraryItems,
	type LibraryItem,
	type LibrarySnapshot,
	type SnapshotStorage
} from './cache.js';

export const LIBRARY_REQUEST_TIMEOUT_MS = 10_000;
const VERIFY_RETRY_MS = 2_000;
const VERIFY_RETRY_MAX_MS = 60_000;
export const LIBRARY_ACCESS_REFUSED_EVENT = 'nntune:library-access-refused';
const legacyFixture = () => import.meta.env.MODE === 'test' || import.meta.env.MODE === 'browser-fixtures';

export const LIBRARY_LAPSED_MESSAGE = 'Your plan has ended. Choose a plan to see your library.';
export const LIBRARY_BODY_MAX_BYTES = 1_048_576;

export interface LibraryRefreshState {
	items: LibraryItem[];
	staleAt: string | null;
	loading: boolean;
	loadError: string | null;
	libraryUnavailable: boolean;
	requiresSignIn: boolean;
	verificationSuspended?: boolean;
}

export interface LibraryRefreshUpdate {
	isCurrent: () => boolean;
	authoritative: boolean;
	authBoundary: boolean;
	sessionBinding?: string;
	accountSession?: AccountSession;
	storageScope?: SnapshotStorage | null;
	deviceScope?: string;
	runIfCurrent?: <T>(work: () => T) => Promise<T | undefined>;
}

export interface LibraryRefresherDeps {
	sessionStorage: () => SnapshotStorage | null;
	invalidateLibraryCache: (status?: number) => void;
	/** `status` is the server's refusal. Without one, this tab still held another listener's library. */
	onAccessRefused?: (status?: number) => void;
	onStateChange?: (state: LibraryRefreshState, update: LibraryRefreshUpdate) => void;
	timeoutMs?: number;
	/** Refreshes again by itself while the sign-in could not be checked, until the server confirms or refuses it. */
	retryVerification?: boolean;
}

export interface LibraryRefresher {
	readonly state: LibraryRefreshState;
	/** `automatic` leaves what is shown as it is until there is an answer. */
	refresh: (fetchFn?: typeof fetch, automatic?: boolean) => Promise<void>;
	handleAuthTransition: (event: Pick<StorageEvent, 'key'> & Partial<Pick<StorageEvent, 'oldValue' | 'newValue'>>) => void;
	handleLocalAuthTransition: () => void;
	suspendVerification: () => void;
	dispose: () => void;
}

export function createLibraryRefresher(deps: LibraryRefresherDeps): LibraryRefresher {
	const timeoutMs = deps.timeoutMs ?? LIBRARY_REQUEST_TIMEOUT_MS;
	const state: LibraryRefreshState = {
		items: [],
		staleAt: null,
		loading: true,
		loadError: null,
		libraryUnavailable: false,
		requiresSignIn: false
	};
	let authenticatedThisLoad = false;
	let verified: { binding: string; fence: AccountSession; storage: SnapshotStorage | null } | undefined;
	let inMemorySnapshot: LibrarySnapshot | null = null;
	let activeRequest: AbortController | null = null;
	let requestGeneration = 0;
	let disposed = false;
	let retryTimer: ReturnType<typeof setTimeout> | undefined;
	let retryWait = VERIFY_RETRY_MS;

	function startReceipt(): () => boolean {
		clearTimeout(retryTimer);
		const generation = ++requestGeneration;
		return () => !disposed && generation === requestGeneration;
	}

	async function refresh(fetchFn: typeof fetch = fetch, automatic = false): Promise<void> {
		if (disposed || activeRequest) return;
		if (!automatic) retryWait = VERIFY_RETRY_MS;
		const isCurrent = startReceipt();
		const controller = new AbortController();
		activeRequest = controller;
		state.loading = true;
		state.loadError = null;
		state.libraryUnavailable = false;
		state.requiresSignIn = false;
		let authoritative = false;
		let binding: string | null = null;
		let timeoutId: ReturnType<typeof setTimeout> | undefined;
		let activeResponse: Response | null = null;
		let activeReader: ReadableStreamDefaultReader<Uint8Array> | null = null;
		let timeoutFired = false;
		let awaitingListing = false;
		let storageScope: SnapshotStorage | null | undefined;

		function cancelResponse(resp: Response | null | undefined): void {
			if (!resp) return;
			try {
				const body = resp.body as ReadableStream | null;
				if (!body) return;
				const result = body.cancel();
				if (result instanceof Promise) result.catch(() => {});
			} catch {}
		}

		function cancelReader(
			reader: ReadableStreamDefaultReader<Uint8Array> | null
		): void {
			if (!reader) return;
			try {
				const result = reader.cancel();
				if (result instanceof Promise) result.catch(() => {});
			} catch {}
		}

		function cancelActiveResponse(): void {
			// When `response.json()` (now `readJsonBody` below) holds the body
			// lock, `body.cancel()` rejects with "locked" and never reaches the
			// underlying source. Cancelling the active reader releases it.
			cancelReader(activeReader);
			if (activeResponse) cancelResponse(activeResponse);
		}

		async function readJsonBody(resp: Response): Promise<unknown> {
			const body = resp.body;
			if (!body) {
				if (typeof resp.arrayBuffer === 'function') {
					const buffer = await resp.arrayBuffer();
					if (buffer.byteLength > LIBRARY_BODY_MAX_BYTES) {
						throw new Error('library request timed out');
					}
					return JSON.parse(new TextDecoder().decode(new Uint8Array(buffer)));
				}
				const data = await resp.json();
				const serialized = JSON.stringify(data) ?? '';
				if (new TextEncoder().encode(serialized).length > LIBRARY_BODY_MAX_BYTES) {
					throw new Error('library request timed out');
				}
				return data;
			}
			const reader = body.getReader() as ReadableStreamDefaultReader<Uint8Array>;
			activeReader = reader;
			try {
				const chunks: Uint8Array[] = [];
				let totalLength = 0;
				for (;;) {
					const { done, value } = await reader.read();
					if (done) break;
					if (value) {
						totalLength += value.length;
						if (totalLength > LIBRARY_BODY_MAX_BYTES) {
							cancelReader(reader);
							throw new Error('library request timed out');
						}
						chunks.push(value);
					}
				}
				const combined = new Uint8Array(totalLength);
				let offset = 0;
				for (const chunk of chunks) {
					combined.set(chunk, offset);
					offset += chunk.length;
				}
				return JSON.parse(new TextDecoder().decode(combined));
			} finally {
				if (activeReader === reader) activeReader = null;
				try {
					reader.releaseLock();
				} catch {}
			}
		}

		let abortReject!: (reason: Error) => void;
		const aborted = new Promise<never>((_, reject) => {
			abortReject = reject;
		});
		aborted.catch(() => {});
		const onAbort = (): void => {
			cancelActiveResponse();
			abortReject(new Error('library request superseded'));
		};
		controller.signal.addEventListener('abort', onAbort, { once: true });

		const timeout = new Promise<never>((_, reject) => {
			timeoutId = setTimeout(() => {
				timeoutFired = true;
				cancelActiveResponse();
				controller.abort();
				reject(new Error('library request timed out'));
			}, timeoutMs);
		});

		function runBeforeDeadline<T>(fence: NonNullable<typeof verified>['fence'], work: () => T) {
			const admitted = fence.run(() => isCurrent() && !controller.signal.aborted ? work() : undefined);
			return Promise.race([admitted, timeout, aborted]).catch(() => undefined);
		}

		function publish(sessionBinding?: string, deviceScope?: string): void {
			if (!isCurrent()) return;
			if (activeRequest === controller) activeRequest = null;
			state.loading = false;
			const fence = authenticatedThisLoad ? verified?.fence : undefined;
			deps.onStateChange?.(state, {
				isCurrent: () => isCurrent() && (!fence || fence.isCurrent()),
				authoritative, authBoundary: false, sessionBinding, deviceScope, accountSession: fence, storageScope,
				runIfCurrent: authoritative && authenticatedThisLoad ? async (work) => {
					const commit = () => isCurrent() ? work() : undefined;
					return fence ? fence.run(commit) : commit();
				} : undefined
			});
		}

		function restoreSnapshot(): void {
			const storage = verified ? verified.storage : deps.sessionStorage();
			const snapshot = authenticatedThisLoad ? inMemorySnapshot ?? loadSnapshot(storage) : null;
			if (!isCurrent()) return;
			state.items = snapshot?.items ?? [];
			state.staleAt = snapshot?.savedAt ?? null;
			if (!snapshot) state.loadError = 'Library is not reachable right now.';
		}

		function refuse(replaced = false, status?: number): true {
			if (isCurrent()) applyAuthTransition(replaced, true, status);
			return true;
		}

		/** Withholds as much as `refuse()`, but nobody refused the sign-in. It only could not be checked. */
		function suspend(): void {
			if (!isCurrent()) return;
			refuse();
			if (!deps.retryVerification || !state.verificationSuspended || disposed || activeRequest) return;
			retryTimer = setTimeout(() => void refresh(fetchFn, true), retryWait);
			retryWait = Math.min(retryWait * 2, VERIFY_RETRY_MAX_MS);
		}

		try {
			if (!automatic) deps.onStateChange?.(state, { isCurrent, authoritative: false, authBoundary: false });
			if (!isCurrent()) return;
			const capture = captureAuthFence();
			const fence = capture && await Promise.race([capture, timeout, aborted]);
			if (!isCurrent()) return;
			awaitingListing = true;
			const fetchPromise = fetchFn('/api/library', {
				headers: KEEPS_UNSENT,
				credentials: 'include',
				signal: controller.signal
			});
			void fetchPromise.then(
				(lateResponse) => {
					if (
						timeoutFired ||
						!isCurrent() ||
						controller.signal.aborted
					) {
						cancelResponse(lateResponse);
					}
				},
				() => {}
			);
			const response = await Promise.race([fetchPromise, timeout, aborted]);
			awaitingListing = false;
			if (!isCurrent() || controller.signal.aborted) {
				cancelResponse(response);
				return;
			}
			activeResponse = response;
			if (response.status === 402) {
				// A member whose plan has ended: show the same paywall the API client shows, not a generic failure.
				const body = await Promise.race([readJsonBody(response), timeout, aborted]).catch(() => null);
				activeResponse = null;
				if (!isCurrent()) return;
				const { paywallFromResponse } = await import('../billing/planLimit.js');
				if (!isCurrent()) return;
				paywallFromResponse({ status: 402, headers: response.headers, body });
				state.items = [];
				state.staleAt = null;
				state.loadError = LIBRARY_LAPSED_MESSAGE;
				return;
			}
			if (!response.ok) {
				activeResponse = null;
				cancelResponse(response);
				if (!isCurrent()) return;
			}
			if (response.status === 404) {
				if (state.verificationSuspended) return void refuse();
				authenticatedThisLoad = false;
				inMemorySnapshot = null;
				state.items = [];
				state.staleAt = null;
				state.libraryUnavailable = true;
				authoritative = true;
				return;
			}
			if (response.status === 401 || response.status === 403) {
				const commitRefusal = () => refuse(true, response.status);
				if (!(fence ? await runBeforeDeadline(fence, commitRefusal) : legacyFixture() && !capture && commitRefusal())) refuse();
				return;
			}
			if (!response.ok) throw new Error(`library request failed (${response.status})`);
			const label = (binding = response.headers?.get(SESSION_BINDING_HEADER) ?? null);
			const storage = deps.sessionStorage();
			if (!isCurrent()) return;
			const previous = verified?.binding ?? libraryScopeBinding(storage);
			if (!validBinding(label) && !(legacyFixture() && !previous && label === null)) return void refuse();
			if (previous && previous !== label) {
				if (fence && await runBeforeDeadline(fence, () => refuse(true))) return;
				return void refuse();
			}
			const payload = await Promise.race([readJsonBody(response), timeout, aborted]);
			if (!isCurrent() || controller.signal.aborted) {
				cancelResponse(response);
				return;
			}
			activeResponse = null;
			const fresh = toLibraryItems(payload);
			if (fresh === null) throw new Error('library response has an invalid shape');
			const commit = () => {
				const snapshot = saveSnapshot(label ? storageScope ?? null : storage, fresh, undefined, !label);
				if (!label) storageScope = scopeLibraryStorage(storage);
				if (!isCurrent()) return;
				authenticatedThisLoad = true;
				state.verificationSuspended = false;
				inMemorySnapshot = { ...snapshot, items: fresh };
				state.items = fresh;
				state.staleAt = null;
				authoritative = true;
			};
			if (!label) return commit();
			if (!fence) return void (capture ? suspend() : refuse());
			const started = await runBeforeDeadline(fence, () => {
				const result = Promise.race([readSession(controller.signal, fence).then(async (named) => {
					if (storage && named?.binding === label && hasUnsent()) await (await import('./scope.js')).lockUnsent(storage, fence, label);
					return named;
				}), timeout, aborted]);
				void result.catch(() => {});
				return { result };
			});
			if (!started) return suspend();
			const named = await started.result;
			const committed = await runBeforeDeadline(fence, () => {
				if (named?.binding !== label) return refuse(true);
				const unsettled = ownerInDoubt(storage), deviceScope = establishVerifiedLibraryScope(storage, label);
				storageScope = scopeLibraryStorage(storage, fence);
				verified = { binding: label, fence, storage: storageScope };
				commit();
				publish(label, deviceScope);
				// Saved albums and artists were hidden until now.
				if (unsettled || ownerInDoubt(storage)) void import('./saved.svelte.js').then(({ saved }) => saved.sync(), () => {});
				return true;
			});
			if (!committed) (named?.binding === label ? suspend : refuse)();
		} catch {
			if (!isCurrent()) return;
			if (state.verificationSuspended || binding !== null) return suspend();
			if (authenticatedThisLoad && verified) {
				const restore = () => { restoreSnapshot(); publish(); return true; };
				if (timeoutFired && awaitingListing) {
					let open = true;
					const expired = new Promise<void>((resolve) => { timeoutId = setTimeout(() => { open = false; resolve(); }, 500); });
					if (await Promise.race([verified.fence.run(() => open && isCurrent() && restore()), expired])) return;
				} else if (await runBeforeDeadline(verified.fence, restore)) return;
				suspend();
			} else restoreSnapshot();
		} finally {
			if (timeoutId !== undefined) clearTimeout(timeoutId);
			controller.signal.removeEventListener('abort', onAbort);
			activeResponse = null;
			activeReader = null;
			if (activeRequest === controller) activeRequest = null;
			if (state.loading) publish();
		}
	}

	function applyAuthTransition(replaced = true, notify = false, status?: number): void {
		if (disposed) return;
		const isCurrent = startReceipt();
		if (!status) activeRequest?.abort();
		if (!isCurrent()) return;
		activeRequest = null;
		authenticatedThisLoad = false;
		if (replaced) verified = undefined;
		state.verificationSuspended = !replaced;
		inMemorySnapshot = null;
		if (replaced && notify) {
			clearToasts();
			if (deps.onAccessRefused) deps.onAccessRefused(status);
			else globalThis.window?.dispatchEvent?.(new Event(LIBRARY_ACCESS_REFUSED_EVENT));
		}
		if (status) deps.invalidateLibraryCache(status);
		else if (replaced) clearSnapshot(deps.sessionStorage());
		if (!isCurrent()) return;
		state.items = [];
		state.staleAt = null;
		state.requiresSignIn = replaced && status !== 403;
		state.loadError = status === 401 ? 'You are signed out or do not have access to this library.'
			: status === 403 ? 'You do not have access to this library.'
			: replaced ? 'Your session changed. Sign in again to see this library.'
			: 'Could not verify your library session. Try again.';
		state.loading = false;
		deps.onStateChange?.(state, { isCurrent, authoritative: true, authBoundary: true });
	}

	function handleAuthTransition(event: Pick<StorageEvent, 'key'> & Partial<Pick<StorageEvent, 'oldValue' | 'newValue'>>): void {
		if (event.key !== LIBRARY_AUTH_TRANSITION_KEY) return;
		if (event.oldValue != null && event.newValue === null) return;
		applyAuthTransition();
	}

	function handleLocalAuthTransition(): void {
		applyAuthTransition();
	}

	function dispose(): void {
		disposed = true;
		clearTimeout(retryTimer);
		activeRequest?.abort();
		activeRequest = null;
	}

	return { state, refresh, handleAuthTransition, handleLocalAuthTransition,
		suspendVerification: () => { if (!state.requiresSignIn) applyAuthTransition(false); }, dispose };
}
