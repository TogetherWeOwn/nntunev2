import { defineListenerStore, listener, type ListenerOwner } from '../listener/index.svelte.js';
import { loadLikes } from './likes.js';

interface LikedCountStore {
	readonly count: number | undefined;
	refresh(): Promise<void>;
	set(songs: number): void;
	adjust(delta: 1 | -1): void;
}

function createOwnerLikedCount(owner: ListenerOwner): LikedCountStore {
	let count = $state<number>();
	let abort: AbortController | undefined;

	owner.onRetire(() => { abort?.abort(); });

	async function refresh() {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		try {
			if (!owner.isCurrent()) return;
			const started = await owner.session.run(() => ({
				response: loadLikes(owner.api, signal)
			}));
			const likes = await started?.response;
			if (likes && !signal.aborted && owner.isCurrent()) {
				count = likes.items.filter((like) => like.kind === 'track').length;
			}
		} catch {}
	}

	return {
		get count() { return count; },
		refresh,
		set(songs: number) { count = songs; },
		adjust(delta: 1 | -1) { if (count !== undefined) count = Math.max(0, count + delta); }
	};
}

const emptyLikedCount = (): LikedCountStore => ({
	count: undefined,
	refresh: async () => {},
	set() {},
	adjust() {}
});

const likedCountStore = defineListenerStore(createOwnerLikedCount, emptyLikedCount);

export const likedCount: LikedCountStore = {
	get count() { return likedCountStore.current.count; },
	async refresh() {
		const owner = listener.current?.isCurrent() ? listener.current : await listener.acquire(undefined, { readOnly: true });
		if (owner) await likedCountStore.forOwner(owner).refresh();
	},
	set(songs: number) {
		if (listener.current) likedCountStore.forOwner(listener.current).set(songs);
	},
	adjust(delta: 1 | -1) {
		if (listener.current) likedCountStore.forOwner(listener.current).adjust(delta);
	}
};
