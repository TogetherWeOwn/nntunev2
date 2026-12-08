import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '../api/client.js';
import { observeAccountSession } from '../auth-fence.js';
import { loadLikes } from './likes.js';

/** Hearted songs for the Liked Songs rows. The shell only reads it, so no other page costs a request. */
function createLikedCount() {
	let count = $state<number>();
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); count = undefined; });

	async function refresh() {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		try {
			const owner = await account.capture({ readOnly: true });
			if (!owner || signal.aborted) return;
			const started = await owner.run(() => ({ response: loadLikes(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal, session: { owner } })) }));
			const likes = await started?.response;
			if (likes && !signal.aborted && owner.isCurrent()) count = likes.items.filter((like) => like.kind === 'track').length;
		} catch {
			// The row just shows no count until the next successful read.
		}
	}

	return {
		get count() { return count; },
		refresh,
		set(songs: number) { count = songs; },
		/** A heart confirmed on this page moves the count without another read. */
		adjust(delta: 1 | -1) { if (count !== undefined) count = Math.max(0, count + delta); }
	};
}

export const likedCount = createLikedCount();
