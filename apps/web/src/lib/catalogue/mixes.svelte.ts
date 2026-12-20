import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { untrack } from 'svelte';
import { ApiClient, ApiError } from '../api/client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import { getMixes, type Mixes } from './mixes-client.js';

export type MixSelection = { owner: AccountSession; following: string[] };

type MixesState =
	| { kind: 'idle' | 'loading' | 'signin' }
	| { kind: 'ready'; data: Mixes; owner: AccountSession; follows: string; readAt: number }
	| { kind: 'error'; reference?: string };

const FRESH_MS = 60_000;

function createMixesStore() {
	let state = $state.raw<MixesState>({ kind: 'idle' });
	let abort: AbortController | undefined;
	const account = observeAccountSession(clear);

	function clear() {
		abort?.abort();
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

	async function load(retry = false, selection?: MixSelection) {
		account.prepare();
		abort?.abort();
		const previous = state;
		state = { kind: 'loading' };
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
			// A return from an artist page can change the mix even within its freshness window.
			const follows = JSON.stringify(ids);
			if (!retry && previous.kind === 'ready' && previous.owner === owner &&
				previous.follows === follows && Date.now() - previous.readAt < FRESH_MS) {
				state = previous;
				return;
			}
			const data = await getMixes(client, ids, signal);
			if (signal.aborted || !owner.isCurrent()) return;
			state = { kind: 'ready', data, owner, follows, readAt: Date.now() };
		} catch (cause) {
			if (signal.aborted) return;
			state = cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	return {
		get state() {
			return state;
		},
		clear,
		load
	};
}

export const mixes = createMixesStore();

export function loadMixesWhileMounted() {
	let first = true;
	$effect.pre(() => {
		if (mixes.state.kind !== 'idle' && !first) return;
		first = false;
		untrack(() => void mixes.load());
	});
}
