import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { SvelteSet } from 'svelte/reactivity';
import { ApiClient } from '../api/client.js';
import { observeAccountSession, type AccountSession } from '../auth-fence.js';
import { pushToast } from '../shell/toasts.js';
import { likedCount } from './liked-count.svelte.js';
import { loadLikes, setTrackLike } from './likes.js';
import type { TrackLikeControl } from './track-like-controls.js';

/**
 * Liked Songs for catalogue song rows, keyed by recording MBID: saving a song saves that recording on
 * the edition the row plays, never its album. A view makes one, offers `controls` for its playable rows and disposes it.
 */
export function createSongLikes() {
	const liked = new SvelteSet<string>();
	const pending = new SvelteSet<string>();
	let scope = $state.raw<{ owner: AccountSession; client: ApiClient }>();
	const account = observeAccountSession(() => {
		scope = undefined;
		liked.clear();
	});

	void (async () => {
		const owner = await account.capture();
		if (!owner) return;
		const started = await owner.run(() => ({ response: loadLikes(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } })) }));
		const likes = await started?.response;
		if (!likes || !owner.isCurrent()) return;
		for (const like of likes.items) if (like.kind === 'track') liked.add(like.targetId);
		scope = { owner, client: new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner, binding: likes.binding } }) };
	})().catch(() => {});

	async function toggle(id: string, on: boolean, copy?: string) {
		const current = scope;
		if (!current || pending.has(id)) return;
		pending.add(id);
		try {
			const started = await current.owner.run(() => ({ response: setTrackLike(current.client, id, !on, copy) }));
			const confirmed = await started?.response;
			if (!confirmed || scope !== current) return;
			if (on) liked.delete(confirmed);
			else liked.add(confirmed);
			likedCount.adjust(on ? -1 : 1);
		} catch {
			if (scope === current) pushToast('Could not update Liked Songs. Try again.');
		} finally {
			pending.delete(id);
		}
	}

	return {
		/** `copy` is the published copy the row plays: a song saved there keeps that edition. */
		controls(recording: string | undefined, copy?: string): TrackLikeControl | undefined {
			if (!scope || !recording) return;
			const id = recording.toLowerCase();
			const on = liked.has(id);
			return { liked: on, pending: pending.has(id), toggle: () => toggle(id, on, copy) };
		},
		dispose: () => account.dispose()
	};
}
