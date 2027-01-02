import { SvelteSet } from 'svelte/reactivity';
import { useListenerLoad } from '../listener/index.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { likedCount } from './liked-count.svelte.js';
import { loadLikes, setTrackLike } from './likes.js';
import type { TrackLikeControl } from './track-like-controls.js';

/**
 * Liked Songs for catalogue song rows, keyed by recording MBID: saving a song saves that recording on
 * the edition the row plays, never its album. A view makes one, offers `controls` for its playable rows.
 */
export function createSongLikes() {
	const load = useListenerLoad(() => true, async (owner, _, signal) => {
		const likes = await loadLikes(owner.api, signal);
		const liked = new SvelteSet(likes.items.filter((like) => like.kind === 'track').map((like) => like.targetId));
		return { owner, client: owner.boundApi(likes.binding), liked, pending: new SvelteSet<string>() };
	});
	const scope = $derived(load.view.kind === 'ready' ? load.view.data : undefined);

	async function toggle(current: NonNullable<typeof scope>, id: string, on: boolean, copy?: string) {
		const { pending, liked, owner } = current;
		if (scope !== current || !owner.ensureCurrent() || pending.has(id)) return;
		pending.add(id);
		try {
			const started = await owner.session.run(() => ({ response: setTrackLike(current.client, id, !on, copy) }));
			const confirmed = await started?.response;
			if (!confirmed || !owner.isCurrent() || scope !== current) return;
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
			const current = scope;
			if (!current || !recording) return;
			const id = recording.toLowerCase();
			const on = current.liked.has(id);
			return { liked: on, pending: current.pending.has(id), toggle: () => toggle(current, id, on, copy) };
		}
	};
}
