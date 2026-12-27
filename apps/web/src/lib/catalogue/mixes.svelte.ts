import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { onMount, untrack } from 'svelte';
import { ApiClient, ApiError } from '../api/client.js';
import { AUTH_LOCK, observeAccountSession, type AccountSession } from '../auth-fence.js';
import { saved } from '../library/saved.svelte.js';
import { isMbid } from './client.js';
import { getMixes, type Mixes } from './mixes-client.js';

type MixesState =
	| { kind: 'idle' | 'loading' | 'signin' }
	| { kind: 'ready'; data: Mixes; session: AccountSession }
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
			// A sign-in in any tab holds this lock, so this waits for the account it leaves.
			await navigator.locks?.request(AUTH_LOCK, { mode: 'shared', signal }, () => {});
			const owner = await account.capture();
			if (!owner) {
				const refused = await withoutOwner(signal);
				if (!signal.aborted) state = refused;
				return;
			}
			const data = await getMixes(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), ids, signal);
			if (signal.aborted) return;
			readKey = key;
			readAt = Date.now();
			state = { kind: 'ready', data, session: owner };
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
		load(retry = false): Promise<void> {
			account.prepare();
			saved.sync();
			const ids = follow();
			const key = ids.join(',');
			if (!retry && state.kind === 'ready' && key === readKey && Date.now() - readAt < FRESH_MS) return Promise.resolve();
			if (!retry && pending && key === pendingKey) return pending;
			if (state.kind !== 'ready') state = { kind: 'loading' };
			pendingKey = key;
			abort?.abort();
			return (pending = read(key, ids));
		},
		/** Another tab can change the account while these mixes stay open. Their songs then play for nobody, and the new listener's mixes load. */
		act(run: (session: AccountSession) => unknown): void {
			if (state.kind !== 'ready') return;
			void (state.session.isCurrent() ? run(state.session) : this.load());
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
