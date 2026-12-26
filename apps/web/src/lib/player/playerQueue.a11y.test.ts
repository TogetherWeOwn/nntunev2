import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import { createQueue, removeTrack, type QueueState, type Track } from './queue.js';

function track(id: string, title: string): Track {
	return {
		id,
		title,
		artist: 'Acceptance Band',
		streamUrl: `/api/demo/audio?track=${id}`,
		artworkUrl: null
	};
}

const FIRST = track('track-mango', 'Mango Season');
const SECOND = track('track-apple', 'Apple Cart');
const THIRD = track('track-zebra', 'Zebra Crossing');
const EXTRA = track('track-kiwi', 'Kiwi Stand');

function renderQueue(state: QueueState): string {
	return render(PlayerQueue, { props: { state } }).body;
}

function nowPlayingTag(body: string): string | null {
	return body.match(/<[a-zA-Z][\w-]*\b[^>]*data-testid="now-playing"[^>]*>/)?.[0] ?? null;
}

function queueListTag(body: string): string | null {
	return body.match(/<(ol|ul)\b[^>]*>/)?.[0] ?? null;
}

describe('PlayerQueue now-playing live region', () => {
	it('announces now-playing politely, never assertively', () => {
		const tag = nowPlayingTag(renderQueue(createQueue([FIRST, SECOND])));

		expect(tag).not.toBeNull();
		const polite = /role="status"/.test(tag ?? '') || /aria-live="polite"/.test(tag ?? '');
		expect(polite).toBe(true);
		expect(tag).not.toMatch(/aria-live="assertive"/);
		expect(tag).not.toMatch(/role="alert"/);
	});
});

describe('PlayerQueue queue list accessible name', () => {
	it('labels the queue list for assistive tech', () => {
		const body = renderQueue(createQueue([FIRST, SECOND]));
		const tag = queueListTag(body);

		expect(tag).not.toBeNull();
		const ariaLabel = tag?.match(/aria-label="([^"]+)"/)?.[1]?.trim();
		const labelledBy = tag?.match(/aria-labelledby="([^"]+)"/)?.[1]?.trim();
		const labelledByTarget =
			labelledBy !== undefined && labelledBy.length > 0
				? labelledBy.split(/\s+/).every((id) => body.includes(`id="${id}"`))
				: false;

		expect(
			(ariaLabel !== undefined && ariaLabel.length > 0) || labelledByTarget,
			`queue list has no accessible name: ${tag}`
		).toBe(true);
	});

	it('keeps the panel list named Playback queue when the last track is removed', () => {
		const single = createQueue([FIRST]);
		for (const { state, currentItems } of [
			{ state: single, currentItems: 1 },
			{ state: removeTrack(single, 0), currentItems: 0 }
		]) {
			const body = render(PlayerQueue, { props: { state, panel: true } }).body;
			expect(body.match(/<li\b[^>]*\saria-current="true"/g) ?? []).toHaveLength(currentItems);
			expect(queueListTag(body)).toMatch(/\saria-label="Playback queue"/);
		}
	});
});
