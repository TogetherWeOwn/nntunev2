import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { onMount, untrack } from 'svelte';
import { ApiClient, ApiError } from '../api/client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import { getMixes, type Mixes } from './mixes-client.js';

export type MixSelection = { owner: AccountSession; following: string[] };

type MixesState =
	| { kind: 'idle' | 'loading' | 'signin' }
	| { kind: 'ready'; data: Mixes }
	| { kind: 'error'; reference?: string };

const FRESH_MS = 60_000;

function createMixesStore() {
	let state = $state.raw<MixesState>({ kind: 'idle' });
	let readAt = 0;
	let pending: Promise<void> | undefined;
	let abort: AbortController | undefined;
	const account = observeAccountSession(clear);

	function clear() {
		abort?.abort();
		pending = undefined;
		readAt = 0;
		state = { kind: 'idle' };
	}

	async function withoutOwner(signal: AbortSignal): Promise<MixesState> {
		try {
			await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }).getMemberSettings(signal);
			return { kind: 'error' };
		} catch (cause) {
			if (!(cause instanceof ApiError)) return { kind: 'error' };
			return cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause.requestId };
		}
	}

	async function read(selection?: MixSelection) {
		const { signal } = (abort = new AbortController());
		try {
			const owner = await account.capture();
			if (signal.aborted) return;
			if (!owner) {
				const result = await withoutOwner(signal);
				if (!signal.aborted) state = result;
				return;
			}
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
			// A direct mix URL has no Home snapshot. Never reuse a previous listener's follows.
			const ids = selection?.owner === owner ? selection.following : (await client.getMemberLibrary(signal))
				.filter((item) => item.kind === 'artist').map((item) => item.id);
			if (signal.aborted || !owner.isCurrent()) return;
			const data = await getMixes(client, ids, signal);
			if (signal.aborted || !owner.isCurrent()) return;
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
		clear,
		async load(retry = false, selection?: MixSelection): Promise<void> {
			account.prepare();
			if (!retry && pending) return pending;
			if (!retry && state.kind === 'ready' && Date.now() - readAt < FRESH_MS) return;
			abort?.abort();
			state = { kind: 'loading' };
			return (pending = read(selection));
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
