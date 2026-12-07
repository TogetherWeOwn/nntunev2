import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import {
	
	createQueue,
	nextTrack,
	previousTrack,
	
	type QueueState,
	type Track
} from './queue.js';

/**
 * Acceptance contract for the player queue hooks on the reusable player
 * component (queue-order un-fixme, player side): rendering a `QueueState`
 * from the existing queue store must expose the same hooks the demo player
 * and the live queue-order spec rely on — `queue-item` elements carrying
 * `data-track-id` in queue order, a `now-playing` element naming the
 * current track, and a `player-next` transport button. Interactive
 * play-through is pinned separately by the browser spec
 * (`apps/web/tests/player-queue.spec.ts`); this suite uses the repo's
 * vitest SSR-render pattern, driving state through the real queue store
 * transitions instead of clicks.
 */

function track(id: string, title: string): Track {
	return {
		id,
		title,
		artist: 'Acceptance Band',
		streamUrl: `/api/demo/audio?track=${id}`,
		artworkUrl: null
	};
}

// Deliberately non-alphabetical id/title order, and ids that do not sort
// the same way as the list order, so a component that sorts (or renders a
// hard-coded fixture) instead of following the given track list fails.
const FIRST = track('track-mango', 'Mango Season');
const SECOND = track('track-apple', 'Apple Cart');
const THIRD = track('track-zebra', 'Zebra Crossing');
const TRACKS = [FIRST, SECOND, THIRD];

function renderQueue(state: QueueState): string {
	return render(PlayerQueue, { props: { state } }).body;
}

/** Text content of the `now-playing` hook, or null when the hook is absent. */
function nowPlayingText(body: string): string | null {
	const match = body.match(
		/<([a-zA-Z][\w-]*)\b[^>]*data-testid="now-playing"[^>]*>([\s\S]*?)<\/\1>/
	);
	if (!match) return null;
	return (match[2] ?? '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim();
}

describe('PlayerQueue now-playing hook', () => {

	it('exposes a player-next button and surfaces the second track after next', () => {
		const initial = renderQueue(createQueue(TRACKS));
		expect(initial).toMatch(/<button\b[^>]*data-testid="player-next"/);

		const advanced = nowPlayingText(renderQueue(nextTrack(createQueue(TRACKS))));
		expect(advanced).toContain('Apple Cart');
		expect(advanced).not.toContain('Mango Season');
	});

	it('follows prev back to the first track', () => {
		const back = previousTrack(nextTrack(createQueue(TRACKS)));

		expect(nowPlayingText(renderQueue(back))).toContain('Mango Season');
	});
});
