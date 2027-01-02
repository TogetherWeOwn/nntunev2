import { listener, probeSignedOut, type ListenerOwner } from '../listener/index.svelte.js';
import { untrack } from 'svelte';
import { type ApiClient, ApiError } from '../api/client.js';
import type { AccountSession } from '../auth-fence.js';
import { otherSignIn, saved, type SavedItem } from '../library/saved.svelte.js';
import { getMixes, type OwnedMixes } from './mixes-client.js';

export type MixSelection = { owner: AccountSession; following: string[] };
export type MixLibrary = MixSelection & { items: SavedItem[] };

type MixesState =
	| { kind: 'idle' | 'loading' | 'signin' }
	| { kind: 'ready'; data: OwnedMixes; library: MixSelection; following: string[]; readAt: number }
	| { kind: 'error'; reference?: string };

const FRESH_MS = 60_000;
const RETRY_MS = 2_000;
const RETRY_MAX_MS = 60_000;
const same = (a: string[], b: string[]) => a.join() === b.join();
const refused = (cause: unknown) => cause instanceof ApiError && (cause.status === 401 || cause.status === 403);

/**
 * One account read of the library. It stays right while the listener's saves finish or fail.
 * While the account cannot be read, it has what this browser kept for the current sign-in, if anything, and reads again until `signal` ends.
 */
export async function openMixLibrary(owner: AccountSession, client: ApiClient, signal: AbortSignal): Promise<MixLibrary> {
	const none = (): SavedItem[] => [];
	let current = $state.raw(none);
	const active = () => !signal.aborted && owner.isCurrent();

	async function read(): Promise<boolean> {
		try {
			const account = await saved.accountItems(owner, client.getMemberLibrary(signal));
			if (active()) current = account;
			return true;
		} catch (cause) {
			if (!active() || refused(cause)) throw cause;
			if (otherSignIn(cause)) current = none;
			const kept = await saved.keptItems();
			if (active() && kept) current = kept;
			return false;
		}
	}

	async function retry() {
		for (let wait = RETRY_MS; ; wait = Math.min(wait * 2, RETRY_MAX_MS)) {
			await new Promise((resolve) => setTimeout(resolve, wait));
			if (!active() || (await read())) return;
		}
	}

	if (!(await read())) {
		void retry().catch(() => {
			if (active()) current = none;
		});
	}
	const items = $derived(current());
	const ids = $derived(items.filter((item) => item.kind === 'artist').map((item) => item.id).join());
	const following = $derived(ids ? ids.split(',') : []);
	return {
		owner,
		get items() {
			return items;
		},
		get following() {
			return following;
		}
	};
}

function createMixesStore() {
	let state = $state.raw<MixesState>({ kind: 'idle' });
	let abort: AbortController | undefined;
	listener.onSwitch((reason) => { if (reason !== 'expired') clear(); });

	function clear() {
		abort?.abort();
		state = { kind: 'idle' };
	}

	async function load(retry = false, selection?: MixSelection) {
		abort?.abort();
		const previous = state;
		state = { kind: 'loading' };
		const { signal } = (abort = new AbortController());
		let active: ListenerOwner | undefined;
		try {
			active = await listener.acquire(signal);
			if (signal.aborted) return;
			if (!active) {
				const result = await probeSignedOut(signal);
				if (!signal.aborted) state = result;
				return;
			}
			const { session: owner, api: client } = active;
			// A direct mix URL has no Home snapshot. Never reuse a previous listener's follows.
			const library = selection?.owner === owner ? selection : await openMixLibrary(owner, client, signal);
			if (signal.aborted || !active.ensureCurrent()) return;
			// A return from an artist page can change the mix even within its freshness window.
			const { following } = library;
			if (!retry && previous.kind === 'ready' && previous.library.owner === owner &&
				same(previous.following, following) && Date.now() - previous.readAt < FRESH_MS) {
				state = { ...previous, library };
				return;
			}
			const data = await getMixes(active, following, signal);
			if (signal.aborted || !active.ensureCurrent()) return;
			state = { kind: 'ready', data, library, following, readAt: Date.now() };
		} catch (cause) {
			if (signal.aborted || (active && !active.ensureCurrent())) return;
			state = cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	return {
		get state() {
			return state;
		},
		/** The listener's follows changed after this mix was asked for. */
		get outdated() {
			return state.kind === 'ready' && !same(state.following, state.library.following);
		},
		clear,
		load
	};
}

export const mixes = createMixesStore();

export function loadMixesWhileMounted() {
	let first = true;
	$effect.pre(() => {
		const stale = mixes.state.kind === 'idle' || mixes.outdated;
		if (!stale && !first) return;
		first = false;
		untrack(() => void mixes.load());
	});
}
