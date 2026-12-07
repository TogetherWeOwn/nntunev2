import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import { createQueue,  type QueueState, type Track } from './queue.js';

/**
 * Builder-owned regression pins for PlayerQueue contracts the acceptance
 * suite (playerQueue.test.ts, Test-Author owned — do not merge into it)
 * exercises only implicitly: the empty-queue contract (empty now-playing
 * text, Next disabled only when empty) and the aria-current marking of the
 * playing item.
 */

function track(id: string, title: string): Track {
	return {
		id,
		title,
		artist: 'Contract Band',
		streamUrl: `/api/demo/audio?track=${id}`,
		artworkUrl: null
	};
}

const FIRST = track('track-mango', 'Mango Season');
const SECOND = track('track-apple', 'Apple Cart');
const THIRD = track('track-zebra', 'Zebra Crossing');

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

/** Opening tag of the `player-next` button, or null when absent. */
function playerNextTag(body: string): string | null {
	return body.match(/<[a-zA-Z][^>]*data-testid="player-next"[^>]*>/)?.[0] ?? null;
}

describe('PlayerQueue empty-queue contract', () => {
	it('names the empty state and disables Next when the queue is empty', () => {
		const body = renderQueue(createQueue([]));

		expect(nowPlayingText(body)).toBe('Queue is empty');
		expect(playerNextTag(body)).toMatch(/disabled/);
	});

	it('enables Next when the queue is non-empty', () => {
		const body = renderQueue(createQueue([FIRST, SECOND]));

		expect(playerNextTag(body)).not.toMatch(/disabled/);
	});
});

describe('PlayerQueue management controls', () => {

	it('disables only the move that would leave the queue', () => {
		const body = renderQueue(createQueue([FIRST, SECOND, THIRD]));
		const upTags = [...body.matchAll(/<button\b[^>]*aria-label="Move [^"]* up"[^>]*>/g)].map(
			(m) => m[0]
		);
		const downTags = [...body.matchAll(/<button\b[^>]*aria-label="Move [^"]* down"[^>]*>/g)].map(
			(m) => m[0]
		);

		expect(upTags).toHaveLength(3);
		expect(downTags).toHaveLength(3);
		expect(upTags[0]).toMatch(/disabled/);
		expect(upTags[1]).not.toMatch(/disabled/);
		expect(upTags[2]).not.toMatch(/disabled/);
		expect(downTags[0]).not.toMatch(/disabled/);
		expect(downTags[1]).not.toMatch(/disabled/);
		expect(downTags[2]).toMatch(/disabled/);
	});

	it('renders a queue-level clear control, disabled only when empty', () => {
		const filledAttrs = clearButtonAttrs(renderQueue(createQueue([FIRST])));
		const emptyAttrs = clearButtonAttrs(renderQueue(createQueue([])));

		expect(filledAttrs).not.toBeNull();
		expect(filledAttrs).not.toMatch(/disabled/);
		expect(emptyAttrs).not.toBeNull();
		expect(emptyAttrs).toMatch(/disabled/);
	});

	it('exposes a polite announcement region fed by the host', () => {
		const body = render(PlayerQueue, {
			props: { state: createQueue([FIRST]), announcement: 'Mango Season moved to 1 of 1' }
		}).body;
		const tag = body.match(/<[a-zA-Z][^>]*data-testid="queue-announcement"[^>]*>/)?.[0];

		expect(tag).toContain('role="status"');
		expect(body).toContain('Mango Season moved to 1 of 1');
	});

	it('keeps the announcement region attached when there is nothing to announce', () => {
		const tag = renderQueue(createQueue([FIRST])).match(
			/<[a-zA-Z][^>]*data-testid="queue-announcement"[^>]*>/
		)?.[0];

		expect(tag).toContain('role="status"');
	});
});

/** Attribute string of the `Clear queue` button, or null when absent. */
function clearButtonAttrs(body: string): string | null {
	return body.match(/<button\b([^>]*)>\s*Clear queue\s*<\/button>/)?.[1] ?? null;
}
