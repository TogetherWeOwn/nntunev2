import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { onMount, untrack } from 'svelte';
import { ApiClient, ApiError } from '../api/client.js';
import { observeAccountSession } from '../auth-fence.js';
import { saved } from '../library/saved.svelte.js';
import { ensureLibraryScope } from '../library/scope.js';
import { isMbid } from './client.js';
import { getMixes, type Mixes } from './mixes-client.js';

type MixesState =
	| { kind: 'idle' | 'loading' | 'signin' }
	| { kind: 'ready'; data: Mixes }
	| { kind: 'error'; reference?: string };

const FRESH_MS = 60_000;

function createMixesStore() {
	let state = $state.raw<MixesState>({ kind: 'idle' });
	let readKey = '';
	let readAt = 0;
	let pendingKey = '';
	let pending: Promise<void> | undefined;
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => {
		abort?.abort();
		pending = undefined;
		readAt = 0;
		state = { kind: 'idle' };
	});

	const follow = () => saved.list('artist').map((item) => item.id).filter(isMbid).sort();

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
			if (signal.aborted) return;
			if (!owner) {
				const result = await withoutOwner(signal);
				if (!signal.aborted) state = result;
				return;
			}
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
		async load(retry = false): Promise<void> {
			// A cold Home mount has no local follows yet. Use the same account's
			// library snapshot for the shelf and the mix it opens.
			await ensureLibraryScope();
			saved.sync();
			await saved.settled();
			account.prepare();
			const ids = follow();
			const key = ids.join(',');
			if (!retry && !pending && state.kind === 'ready' && key === readKey && Date.now() - readAt < FRESH_MS) return;
			if (!retry && pending && key === pendingKey) return pending;
			if (state.kind !== 'ready') state = { kind: 'loading' };
			pendingKey = key;
			abort?.abort();
			return (pending = read(key, ids));
		}
	};
}

export const mixes = createMixesStore();

export function loadMixesWhileMounted() {
	onMount(() => void mixes.load());
	$effect(() => {
		if (mixes.state.kind === 'idle') untrack(() => void mixes.load());
	});
}
