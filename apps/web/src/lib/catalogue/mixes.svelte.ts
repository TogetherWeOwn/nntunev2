import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { onMount, untrack } from 'svelte';
import { ApiClient, ApiError } from '../api/client.js';
import { observeAccountSession } from '../auth-fence.js';
import { saved } from '../library/saved.svelte.js';
import { isMbid } from './client.js';
import { getMixes, type Mixes } from './mixes-client.js';

type MixesState =
	| { kind: 'idle' | 'loading' | 'signin' }
	| { kind: 'ready'; data: Mixes }
	| { kind: 'error'; reference?: string };

/** Home, the hub and a mix page share one read for this long. */
const FRESH_MS = 60_000;

function createMixesStore() {
	let state = $state.raw<MixesState>({ kind: 'idle' });
	let readKey = '';
	let readAt = 0;
	let pendingKey = '';
	let pending: Promise<void> | undefined;
	let abort: AbortController | undefined;
	// Mixes belong to one account; the next member must not see them.
	const account = observeAccountSession(() => {
		abort?.abort();
		pending = undefined;
		readAt = 0;
		state = { kind: 'idle' };
	});

	/** Saved artists steer the mixes; the server only reads them for this answer. */
	const follow = () => saved.list('artist').map((item) => item.id).filter(isMbid).sort();

	/** No account scope to read under: ask the server who this is, so a gone session says sign in and a failure has a reference. */
	async function withoutOwner(signal: AbortSignal): Promise<MixesState> {
		try {
			await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }).getMemberSettings(signal);
			return { kind: 'error' };
		} catch (cause) {
			if (!(cause instanceof ApiError)) return { kind: 'error' };
			return cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause.requestId };
		}
	}

	async function read(key: string, ids: string[]) {
		const { signal } = (abort = new AbortController());
		try {
			const owner = await account.capture();
			if (!owner) return void (state = await withoutOwner(signal));
			const data = await getMixes(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), ids, signal);
			if (signal.aborted) return;
			readKey = key;
			readAt = Date.now();
			state = { kind: 'ready', data };
		} catch (cause) {
			if (signal.aborted) return;
			state = cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		} finally {
			if (abort?.signal === signal) pending = undefined;
		}
	}

	return {
		get state() {
			return state;
		},
		/** Reads the mixes unless a read from the last minute (or one in flight) already answers it; `retry` always reads. */
		load(retry = false): Promise<void> {
			account.prepare();
			saved.sync();
			const ids = follow();
			const key = ids.join(',');
			if (!retry && state.kind === 'ready' && key === readKey && Date.now() - readAt < FRESH_MS) return Promise.resolve();
			if (!retry && pending && key === pendingKey) return pending;
			// Old mixes stay on screen while a newer answer is on its way.
			if (state.kind !== 'ready') state = { kind: 'loading' };
			pendingKey = key;
			abort?.abort();
			return (pending = read(key, ids));
		}
	};
}

export const mixes = createMixesStore();

/** Call while a component initialises: reads the mixes now, and again whenever an account change empties the store. */
export function loadMixesWhileMounted() {
	onMount(() => void mixes.load());
	$effect(() => {
		if (mixes.state.kind === 'idle') untrack(() => void mixes.load());
	});
}
