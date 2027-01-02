import type { ApiClient } from '../api/client.js';
import type { AccountSession } from '../auth-fence.js';

const OWNER = Symbol('nntune.listener');
const OWNER_BRAND: unique symbol = Symbol('nntune.owner');
declare const LISTENER_BRAND: unique symbol;

export type Owned<T> = T & {
	readonly [LISTENER_BRAND]: 'load playable data through listener (src/lib/listener)';
};

export interface ListenerOwner {
	readonly [OWNER_BRAND]: 'acquire a listener through listener (src/lib/listener)';
	readonly session: AccountSession;
	readonly signal: AbortSignal;
	readonly api: ApiClient;
	boundApi(binding?: string, baseUrl?: string): ApiClient;
	isCurrent(): boolean;
	ensureCurrent(): boolean;
	own<T extends object>(value: T): Owned<T>;
	ownAll<T extends object>(values: readonly T[]): Owned<T>[];
	store<T>(key: symbol, create: (owner: ListenerOwner) => T): T;
	onRetire(fn: () => void): () => void;
}

export interface ManagedListenerOwner extends ListenerOwner {
	readonly _dispose: () => void;
}

type OwnedCarrier = { readonly [OWNER]?: ListenerOwner };

export function ownerOfItem(item: object | undefined | null): ListenerOwner | undefined {
	if (!item || typeof item !== 'object') return undefined;
	return (item as OwnedCarrier)[OWNER];
}

export function ownerOf(items: readonly Owned<object>[]): ListenerOwner | undefined {
	if (!items.length) return undefined;
	const first = ownerOfItem(items[0]);
	if (!first) return undefined;
	for (let i = 1; i < items.length; i++) {
		if (ownerOfItem(items[i]) !== first) return undefined;
	}
	return first;
}

export function deriveOwned<S extends object, T extends object>(source: Owned<S>, next: T): Owned<T> {
	const owner = ownerOfItem(source);
	if (!owner) return next as unknown as Owned<T>;
	return owner.own(next);
}

export function preserveOwner<T extends object>(source: object, next: T): T {
	const owner = ownerOfItem(source);
	return owner ? owner.own(next) : next;
}

export function createListenerOwner(
	session: AccountSession,
	{ api, boundApi, onStale }: {
		api: ApiClient;
		boundApi: (binding?: string, baseUrl?: string) => ApiClient;
		onStale: (owner: ManagedListenerOwner) => void;
	}
): ManagedListenerOwner {
	const controller = new AbortController();
	const stores = new Map<symbol, unknown>();
	const retireHooks = new Set<() => void>();
	let disposed = false;

	const dispose = () => {
		if (disposed) return;
		disposed = true;
		controller.abort();
		stores.clear();
		for (const hook of [...retireHooks]) {
			try { hook(); } catch {}
		}
		retireHooks.clear();
	};

	const onSessionAbort = () => dispose();
	if (session.signal.aborted) dispose();
	else session.signal.addEventListener('abort', onSessionAbort, { once: true });

	const isCurrent = () => !disposed && !controller.signal.aborted && session.isCurrent();

	const owner: ManagedListenerOwner = {
		[OWNER_BRAND]: 'acquire a listener through listener (src/lib/listener)',
		session,
		signal: controller.signal,
		api,
		boundApi,
		isCurrent,
		ensureCurrent() {
			if (isCurrent()) return true;
			onStale(owner);
			return false;
		},
		own<T extends object>(value: T): Owned<T> {
			const existing = (value as OwnedCarrier)[OWNER];
			if (existing === owner) return value as Owned<T>;
			if (existing !== undefined) throw new Error('Cannot transfer listener ownership across accounts');
			return Object.assign({ ...value }, { [OWNER]: owner }) as unknown as Owned<T>;
		},
		ownAll<T extends object>(values: readonly T[]): Owned<T>[] {
			return values.map((value) => owner.own(value));
		},
		store<T>(key: symbol, create: (scope: ListenerOwner) => T): T {
			if (!stores.has(key)) stores.set(key, create(owner));
			return stores.get(key) as T;
		},
		onRetire(fn: () => void) {
			if (disposed) {
				try { fn(); } catch {}
				return () => {};
			}
			retireHooks.add(fn);
			return () => { retireHooks.delete(fn); };
		},
		_dispose: () => {
			session.signal.removeEventListener('abort', onSessionAbort);
			dispose();
		}
	};

	return owner;
}
