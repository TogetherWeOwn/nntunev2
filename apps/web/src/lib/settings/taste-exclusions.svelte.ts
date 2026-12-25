import { untrack } from 'svelte';
import { ApiError, type TasteKind } from '../api/client.js';
import { defineListenerStore, listener, type ListenerOwner } from '../listener/index.svelte.js';
import { pushToast } from '../shell/toasts.js';

const keyOf = (kind: TasteKind, id: string) => `${kind}:${id}`;

interface TasteExclusionsStore {
	readonly loaded: boolean;
	load(): Promise<void>;
	has(kind: TasteKind, id: string): boolean;
	set(kind: TasteKind, id: string, on: boolean): Promise<boolean>;
}

function createOwnerTasteExclusions(owner: ListenerOwner): TasteExclusionsStore {
	let excluded = $state.raw<ReadonlySet<string>>(new Set());
	let loaded = $state(false);
	let pending: Promise<void> | undefined;
	let saves: Promise<unknown> = Promise.resolve();

	const write = (key: string, on: boolean) => {
		const next = new Set(excluded);
		if (on) next.add(key);
		else next.delete(key);
		excluded = next;
	};

	function load() {
		if (!owner.isCurrent()) return Promise.resolve();
		return (pending ??= (async () => {
			try {
				const items = await owner.api.getTasteExclusions(owner.signal);
				if (owner.isCurrent()) {
					excluded = new Set(items.map(({ kind, target_id }) => keyOf(kind, target_id)));
					loaded = true;
				}
			} catch (cause) {
				if (owner.isCurrent() && !(cause instanceof ApiError && cause.status === 401)) pending = undefined;
			}
		})());
	}

	return {
		get loaded() { return loaded; },
		load,
		has: (kind: TasteKind, id: string) => excluded.has(keyOf(kind, id)),
		async set(kind: TasteKind, id: string, on: boolean) {
			if (!owner.ensureCurrent()) return false;
			const key = keyOf(kind, id);
			write(key, on);
			const save = saves.then(async () => {
				if (!owner.isCurrent()) throw new Error('Account changed');
				await owner.api.setTasteExclusion(kind, id, on);
			});
			saves = save.catch(() => {});
			try {
				await save;
				pushToast(on ? 'Excluded from your taste profile.' : 'Included in your taste profile.');
				return true;
			} catch {
				if (owner.isCurrent() && excluded.has(key) === on) write(key, !on);
				pushToast('We couldn’t update your taste profile. Try again.');
				return false;
			}
		}
	};
}

const emptyTasteExclusions = (): TasteExclusionsStore => ({
	loaded: false,
	load: async () => {},
	has: () => false,
	set: async () => false
});

const tasteStore = defineListenerStore(createOwnerTasteExclusions, emptyTasteExclusions);

export const tasteExclusionsFor = (owner: ListenerOwner): TasteExclusionsStore => tasteStore.forOwner(owner);

export const tasteExclusions: TasteExclusionsStore = {
	get loaded() { return tasteStore.current.loaded; },
	async load() {
		const owner = listener.current?.isCurrent() ? listener.current : await listener.acquire();
		if (owner) await tasteStore.forOwner(owner).load();
	},
	has: (kind, id) => tasteStore.current.has(kind, id),
	async set(kind, id, on) {
		const owner = untrack(() => listener.current);
		if (!owner || !owner.ensureCurrent()) return false;
		return tasteStore.forOwner(owner).set(kind, id, on);
	}
};
