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
const TRACKS = [FIRST, SECOND, THIRD];

function renderQueue(state: QueueState): string {
	return render(PlayerQueue, { props: { state } }).body;
}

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
		const tracks = [FIRST, { ...SECOND, artist: 'Apple Trio' }, THIRD];
		const back = previousTrack(nextTrack(createQueue(tracks)));

		expect(nowPlayingText(renderQueue(back))).toBe('Now playing: Mango Season — Acceptance Band');
	});
});
