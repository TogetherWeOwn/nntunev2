import { untrack } from 'svelte';
import { ApiError } from '../api/client.js';
import { defineListenerStore, listener, probeSignedOut, type ListenerOwner } from '../listener/index.svelte.js';
import { saved } from '../library/saved.svelte.js';
import { isMbid } from './client.js';
import { getMixes, type OwnedMixes } from './mixes-client.js';

type MixesState =
	| { kind: 'idle' | 'loading' | 'signin' }
	| { kind: 'ready'; data: OwnedMixes }
	| { kind: 'error'; reference?: string };

const FRESH_MS = 60_000;
const follow = () => saved.list('artist').map((item) => item.id).filter(isMbid).sort();

interface OwnerMixesStore {
	readonly state: MixesState;
	load(retry?: boolean): Promise<void>;
}

function createOwnerMixes(owner: ListenerOwner): OwnerMixesStore {
	let state = $state.raw<MixesState>({ kind: 'idle' });
	let readKey = '';
	let readAt = 0;
	let pendingKey = '';
	let pending: Promise<void> | undefined;
	let abort: AbortController | undefined;

	owner.onRetire(() => { abort?.abort(); });

	async function read(key: string, ids: string[]) {
		const { signal } = (abort = new AbortController());
		try {
			const data = await getMixes(owner, ids, signal);
			if (signal.aborted) return;
			if (!owner.ensureCurrent()) return;
			readKey = key;
			readAt = Date.now();
			state = { kind: 'ready', data };
		} catch (cause) {
			if (signal.aborted) return;
			if (!owner.ensureCurrent()) return;
			state = cause instanceof ApiError && cause.status === 401
				? { kind: 'signin' }
				: { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		} finally {
			if (abort?.signal === signal) pending = undefined;
		}
	}

	return {
		get state() { return state; },
		load(retry = false): Promise<void> {
			if (!owner.ensureCurrent()) return Promise.resolve();
			saved.sync();
			const ids = follow();
			const key = ids.join(',');
			if (!retry && state.kind === 'ready' && key === readKey && Date.now() - readAt < FRESH_MS) return Promise.resolve();
			if (!retry && pending && key === pendingKey) return pending;
			if (state.kind !== 'ready') state = { kind: 'loading' };
			pendingKey = key;
			abort?.abort();
			return (pending = read(key, ids));
		}
	};
}

const emptyMixes = (): OwnerMixesStore => ({
	state: { kind: 'idle' },
	load: async () => {}
});

const mixesStore = defineListenerStore(createOwnerMixes, emptyMixes);

function createMixesFacade() {
	let noOwnerState = $state.raw<MixesState>({ kind: 'idle' });
	let acquireAbort: AbortController | undefined;

	listener.onSwitch((reason) => {
		if (reason === 'expired') return;
		acquireAbort?.abort();
		noOwnerState = { kind: 'idle' };
	});

	return {
		get state(): MixesState {
			return listener.current ? mixesStore.forOwner(listener.current).state : noOwnerState;
		},
		async load(retry = false): Promise<void> {
			const existing = untrack(() => listener.current);
			if (existing?.isCurrent()) return mixesStore.forOwner(existing).load(retry);
			acquireAbort?.abort();
			const { signal } = (acquireAbort = new AbortController());
			noOwnerState = { kind: 'loading' };
			const owner = await listener.acquire(signal);
			if (signal.aborted) return;
			if (!owner) {
				const refused = await probeSignedOut(signal);
				if (!signal.aborted) noOwnerState = refused;
				return;
			}
			noOwnerState = { kind: 'idle' };
			return mixesStore.forOwner(owner).load(retry);
		}
	};
}

export const mixes = createMixesFacade();

export function loadMixesWhileMounted() {
	$effect(() => {
		void listener.revision;
		untrack(() => void mixes.load());
	});
}
