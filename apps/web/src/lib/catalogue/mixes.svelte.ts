import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { untrack } from 'svelte';
import { ApiClient, ApiError } from '../api/client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import { saved, type SavedItem } from '../library/saved.svelte.js';
import { getMixes, type Mixes } from './mixes-client.js';

export type MixSelection = { owner: AccountSession; following: string[] };

type MixesState =
	| { kind: 'idle' | 'loading' | 'signin' }
	| { kind: 'ready'; data: Mixes; owner: AccountSession; follows: string; readAt: number }
	| { kind: 'error'; reference?: string };

const FRESH_MS = 60_000;

const artists = (items: SavedItem[]) => items.filter((item) => item.kind === 'artist');
const localArtists = () => new Set(artists(saved.items).map((item) => item.id));

// Library may hydrate and then change while the listener is on an artist
// page. Keep observing until the listener changes, even between routes.
type Follows = { selected: Set<string>; pending: Set<string> };
const changes = new WeakMap<AccountSession, Follows>();
const mounted = new Set<() => void>();

export function watchFollows(refresh: () => void) {
	$effect.pre(() => {
		mounted.add(refresh);
		return () => mounted.delete(refresh);
	});
}

function followChanges(owner: AccountSession) {
	const existing = changes.get(owner);
	if (existing) return existing;
	let previous = localArtists();
	const follows: Follows = { selected: previous, pending: new Set() };
	changes.set(owner, follows);
	const dispose = $effect.root(() => {
		$effect.pre(() => {
			const next = localArtists();
			let changed = false;
			for (const id of new Set([...previous, ...next])) {
				if (previous.has(id) === next.has(id)) continue;
				// Loading a follow already present in the last read isn't a new save.
				if (follows.selected.has(id) === next.has(id)) {
					follows.pending.delete(id);
					continue;
				}
				follows.pending.add(id);
				changed = true;
			}
			previous = next;
			if (changed && owner.isCurrent()) untrack(() => mounted.forEach((refresh) => refresh()));
		});
	});
	owner.signal?.addEventListener('abort', dispose, { once: true });
	return follows;
}

export async function readMixLibrary(client: ApiClient, owner: AccountSession, signal: AbortSignal) {
	// Compare local changes only within one listener. The whole saved list can
	// still belong to a previous listener when Discovery mounts.
	const follows = followChanges(owner);
	const pending = follows.pending;
	const rows = await client.getMemberLibrary(signal);
	if (signal.aborted || !owner.isCurrent()) return [];
	const items = rows.flatMap((row): SavedItem[] => row.kind === 'playlist' ? [] : [{
		kind: row.kind, id: row.id, title: row.title, subtitle: row.subtitle,
		artPath: row.art_path, savedAt: row.saved_at
	}]);

	// The read can beat the save or arrive late. Keep only the changes the
	// server hasn't reflected yet. A rejected write reverses saved.items.
	const local = localArtists();
	const remote = new Set(artists(items).map((item) => item.id));
	for (const id of pending) {
		if (remote.has(id) === local.has(id)) pending.delete(id);
	}
	const added = artists(saved.items).filter((item) => pending.has(item.id));
	const selection = [...added, ...items.filter((item) => item.kind !== 'artist' || !pending.has(item.id))];
	follows.selected = new Set(artists(selection).map((item) => item.id));
	return selection;
}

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
			const ids = selection?.owner === owner ? selection.following : (await readMixLibrary(client, owner, signal))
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
	watchFollows(() => void mixes.load());
	let first = true;
	$effect.pre(() => {
		if (mixes.state.kind !== 'idle' && !first) return;
		first = false;
		untrack(() => void mixes.load());
	});
}
