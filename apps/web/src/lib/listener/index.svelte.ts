import { onDestroy, untrack } from 'svelte';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError } from '../api/client.js';
import {
	captureAuthFence,
	currentListener,
	generation,
	isSameListener,
	signingIn,
	signInMarks,
	signInSettled,
	subscribeAuthFenceInvalidation,
	type AccountSession
} from '../auth-fence.js';
import { subscribeLocalAuthTransition } from '../auth-transition.js';
import { LIBRARY_AUTH_TRANSITION_KEY } from '../library/storage-keys.js';
import { clearToasts, pushToast } from '../shell/toasts.js';
import { clearSignedInEmail } from '../signed-in-email.js';
import {
	createListenerOwner,
	type ListenerOwner,
	type ManagedListenerOwner,
	type Owned
} from './ownership.js';

export { deriveOwned, ownerOf, ownerOfItem, preserveOwner, type ListenerOwner, type Owned } from './ownership.js';

const SIGN_IN_TURNS = 3;

export type SwitchReason = 'local' | 'transition' | 'signin' | 'fence' | 'stale' | 'expired';

function createListenerHost() {
	let current = $state.raw<ManagedListenerOwner | null>(null);
	let revision = $state(0);
	let localWatched = false;
	let windowWatched = false;
	let watcher: AbortController | undefined;
	let unsubLocal: (() => void) | undefined;
	const switchListeners = new Set<(reason: SwitchReason, retired: ListenerOwner | null) => void>();
	const stalePressListeners = new Set<(owner: ListenerOwner) => void>();
	const installHooks = new Set<(owner: ListenerOwner) => void>();

	function ensureWatched() {
		if (!localWatched) {
			localWatched = true;
			unsubLocal = subscribeLocalAuthTransition(() => retire(undefined, 'local'));
		}
		if (windowWatched || typeof window === 'undefined' || typeof window.addEventListener !== 'function') return;
		windowWatched = true;
		watcher = new AbortController();
		subscribeAuthFenceInvalidation(() => retire(undefined, 'fence'), watcher.signal);
		window.addEventListener(
			'storage',
			({ key, oldValue, newValue }) => {
				if (key === LIBRARY_AUTH_TRANSITION_KEY && !(oldValue != null && newValue === null)) {
					const reason = typeof newValue === 'string' && newValue.startsWith('signin:') ? 'signin' : 'transition';
					const held = peek();
					// A refused library read (403) sends the same word as a sign-out, but the generation stays.
					if (reason === 'transition' && held?.isCurrent()) notifySwitch(reason, held);
					else retire(undefined, reason);
				}
			},
			{ signal: watcher.signal }
		);
	}

	function notifySwitch(reason: SwitchReason, retired: ListenerOwner | null) {
		for (const fn of [...switchListeners]) {
			try { fn(reason, retired); } catch {}
		}
	}

	function notifyStalePress(owner: ListenerOwner) {
		for (const fn of [...stalePressListeners]) {
			try { fn(owner); } catch {}
		}
	}

	const peek = () => untrack(() => current);
	const bumpRevision = () => { revision = untrack(() => revision) + 1; };

	function retire(target?: ManagedListenerOwner, reason: SwitchReason = 'transition'): void {
		const previous = peek();
		if (target && previous !== target) return;
		current = null;
		if (previous) previous._dispose();
		if (reason === 'stale') {
			clearToasts();
			clearSignedInEmail();
		}
		bumpRevision();
		notifySwitch(reason, previous);
	}

	function handleStaleOwner(stale: ManagedListenerOwner): void {
		if (peek() === stale) retire(stale, 'stale');
		notifyStalePress(stale);
	}

	function install(session: AccountSession): ManagedListenerOwner {
		const previous = peek();
		if (previous?.session === session && previous.isCurrent()) return previous;
		if (previous) {
			current = null;
			previous._dispose();
		}
		const api = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: session } });
		const boundApi = (binding?: string, baseUrl = PUBLIC_API_BASE_URL) =>
			new ApiClient({ baseUrl, session: { owner: session, ...(binding && { binding }) } });
		const scope = createListenerOwner(session, {
			api,
			boundApi,
			onStale: handleStaleOwner
		});
		for (const hook of installHooks) {
			try { hook(scope); } catch {}
		}
		current = scope;
		if (previous) {
			bumpRevision();
			notifySwitch('fence', previous);
		}
		session.signal.addEventListener('abort', () => retire(scope, 'fence'), { once: true });
		return scope;
	}

	async function acquire(signal?: AbortSignal, options?: Parameters<typeof captureAuthFence>[0]): Promise<ListenerOwner | undefined> {
		ensureWatched();
		const existing = peek();
		if (existing && !existing.isCurrent()) {
			retire(existing, 'expired');
		}
		for (let turn = 1; turn <= SIGN_IN_TURNS; turn++) {
			await signInSettled(signal).catch(() => undefined);
			if (signal?.aborted) return undefined;
			let session: AccountSession | undefined;
			try {
				session = await captureAuthFence(options);
			} catch {
				return undefined;
			}
			if (signal?.aborted) return undefined;
			if (session?.isCurrent()) return install(session);
			if (options?.readOnly) return undefined;
		}
		return undefined;
	}

	/** A load can wait for the next listener. A press belongs only to the listener at the instant of the press.
	 * null means the change interrupted the press and we already told the member. */
	async function forPress(signal?: AbortSignal, options?: Parameters<typeof captureAuthFence>[0]) {
		if (signal?.aborted || (options?.readOnly && !generation())) return;
		const pressed = currentListener();
		const [interrupted, marks] = await Promise.all([pressed.interrupted ?? signingIn(), signInMarks()]).catch(() => [true, undefined] as const);
		const dropped = () => {
			// A page that reloaded during the sign-in found nobody. Now it can load for whoever is signed in.
			const held = peek();
			if (held) held.ensureCurrent();
			else notifySwitch('stale', null);
			pushToast('We couldn’t do that. Try again.');
			return null;
		};
		if (interrupted) return dropped();
		if (signal?.aborted) return;
		const owner = await acquire(signal, options);
		if (!owner) return;
		// The browser may have given the same sign-in a generation after storage recovered.
		return owner.isCurrent() && (pressed.isCurrent() || (marks && isSameListener(owner.session, pressed.generation, marks))) ? owner : dropped();
	}

	function fromSession(session: AccountSession): ListenerOwner {
		ensureWatched();
		const existing = peek();
		if (existing?.session === session && existing.isCurrent()) return existing;
		if (session.isCurrent()) return install(session);
		const api = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: session } });
		const boundApi = (binding?: string, baseUrl = PUBLIC_API_BASE_URL) =>
			new ApiClient({ baseUrl, session: { owner: session, ...(binding && { binding }) } });
		return createListenerOwner(session, { api, boundApi, onStale: handleStaleOwner });
	}

	function fixtureOwner(): ListenerOwner | undefined {
		if (import.meta.env.MODE !== 'test' && import.meta.env.MODE !== 'browser-fixtures') return undefined;
		ensureWatched();
		const existing = peek();
		if (existing?.isCurrent()) return existing;
		const controller = new AbortController();
		const session: AccountSession = {
			generation: 'legacy-fixture',
			signal: controller.signal,
			isCurrent: () => !controller.signal.aborted,
			run: async (work) => (controller.signal.aborted ? undefined : work())
		};
		const api = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: session } });
		const boundApi = (binding?: string, baseUrl = PUBLIC_API_BASE_URL) =>
			new ApiClient({ baseUrl, session: { owner: session, ...(binding && { binding }) } });
		const scope = createListenerOwner(session, { api, boundApi, onStale: handleStaleOwner });
		const offSwitch = (reason: SwitchReason) => {
			if (reason !== 'expired') controller.abort();
		};
		switchListeners.add(offSwitch);
		scope.onRetire(() => switchListeners.delete(offSwitch));
		return scope;
	}

	return {
		get current(): ListenerOwner | null {
			ensureWatched();
			return current;
		},
		get revision(): number {
			ensureWatched();
			return revision;
		},
		acquire,
		forPress,
		fromSession,
		fixtureOwner,
		reset(): void {
			retire();
		},
		onSwitch(fn: (reason: SwitchReason, retired: ListenerOwner | null) => void): () => void {
			ensureWatched();
			switchListeners.add(fn);
			return () => { switchListeners.delete(fn); };
		},
		onStalePress(fn: (owner: ListenerOwner) => void): () => void {
			ensureWatched();
			stalePressListeners.add(fn);
			return () => { stalePressListeners.delete(fn); };
		},
		_registerStore(fn: (owner: ListenerOwner) => void): void {
			installHooks.add(fn);
			if (current) {
				try { fn(current); } catch {}
			}
		}
	};
}

export const listener = createListenerHost();

export function defineListenerStore<T>(
	create: (owner: ListenerOwner) => T,
	empty: () => T
): { readonly current: T; forOwner(owner: ListenerOwner): T } {
	const key = Symbol('nntune.listener.store');
	const idle = empty();
	// Instantiate outside reactive derivations so Svelte 5 tracks reads of store $state.
	listener._registerStore((owner) => owner.store(key, create));
	return {
		get current(): T {
			const owner = listener.current;
			return owner ? owner.store(key, create) : idle;
		},
		forOwner(owner: ListenerOwner): T {
			return owner.store(key, create);
		}
	};
}

export type ListenerView<T> =
	| { kind: 'loading' }
	| { kind: 'signin' }
	| { kind: 'missing' }
	| { kind: 'unsupported' }
	| { kind: 'ready'; data: T }
	| { kind: 'error'; reference?: string; cause?: unknown };

export async function probeSignedOut(signal: AbortSignal): Promise<{ kind: 'signin' } | { kind: 'error'; reference?: string }> {
	try {
		await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }).getMemberSettings(signal);
		return { kind: 'error' };
	} catch (cause) {
		if (!(cause instanceof ApiError)) return { kind: 'error' };
		return cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause.requestId };
	}
}

export function useListenerLoad<K, T>(
	key: () => K,
	read: (owner: ListenerOwner, current: K, signal: AbortSignal) => Promise<T | null | undefined>,
	options: {
		missingOnNull?: boolean;
		missingOn404?: boolean;
		unsupportedWithoutLocks?: boolean;
		retryNoOwnerMs?: number;
		probeUnauthorizedOnNoOwner?: boolean;
		skip?: (current: K) => 'missing' | 'idle' | false;
	} = {}
) {
	let view = $state.raw<ListenerView<T>>({ kind: 'loading' });
	let attempt = $state(0);
	let abort: AbortController | undefined;

	onDestroy(() => { abort?.abort(); });

	async function probeNoOwner(signal: AbortSignal): Promise<ListenerView<T>> {
		if (options.unsupportedWithoutLocks && typeof navigator !== 'undefined' && !navigator.locks) {
			return { kind: 'unsupported' };
		}
		if (!options.probeUnauthorizedOnNoOwner) return { kind: 'error' };
		return probeSignedOut(signal);
	}

	async function load(currentKey: K, quiet = false) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		const skip = options.skip?.(currentKey);
		if (skip === 'missing') { view = { kind: 'missing' }; return; }
		if (skip === 'idle') return;
		if (!quiet) view = { kind: 'loading' };
		let owner: ListenerOwner | undefined;
		try {
			owner = await listener.acquire(signal);
			if (signal.aborted) return;
			if (!owner) {
				const fallback = await probeNoOwner(signal);
				if (!signal.aborted && options.retryNoOwnerMs && fallback.kind === 'error') {
					const retry = setTimeout(() => void load(currentKey, true), options.retryNoOwnerMs);
					signal.addEventListener('abort', () => clearTimeout(retry), { once: true });
				}
				if (!signal.aborted && (!quiet || fallback.kind === 'signin')) view = fallback;
				return;
			}
			const data = await read(owner, currentKey, signal);
			if (signal.aborted) return;
			if (!owner.ensureCurrent()) return;
			if (data === null || data === undefined) {
				if (options.missingOnNull) view = { kind: 'missing' };
				return;
			}
			view = { kind: 'ready', data };
		} catch (cause) {
			if (signal.aborted) return;
			if (owner && !owner.ensureCurrent()) return;
			if (cause instanceof ApiError && cause.status === 401) view = { kind: 'signin' };
			else if (options.missingOn404 && cause instanceof ApiError && cause.status === 404) view = { kind: 'missing' };
			else if (!quiet) view = { kind: 'error', cause, reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	$effect(() => {
		const currentKey = key();
		void attempt;
		void listener.revision;
		untrack(() => void load(currentKey));
	});

	return {
		get view(): ListenerView<T> { return view; },
		retry() { attempt += 1; },
		refresh(quiet = false) {
			if (quiet) void load(untrack(key), true);
			else attempt += 1;
		}
	};
}
