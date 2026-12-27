import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import { createQueue, type Track } from './queue.js';

const TRACKS: Track[] = [
	{ id: 'queue-coral', title: 'Coral Night', artist: 'Mira', streamUrl: '' },
	{ id: 'unnamed-queue', title: '  ', artist: '', streamUrl: '' }
];

function body(): string {
	return render(PlayerQueue, {
		props: { state: { ...createQueue(TRACKS), currentIndex: 1 } }
	}).body;
}

function hook(html: string, id: string): string {
	const match = new RegExp(
		`<([\\w-]+)\\b[^>]*data-testid="${id}"[^>]*>([\\s\\S]*?)<\\/\\1>`
	).exec(html);
	expect(match, `${id} presentation is missing`).not.toBeNull();
	return match?.[2].replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim() ?? '';
}

describe('blank-title accessible names', () => {
	it('names the blank-title current track by id in now-playing', () => {
		expect(hook(body(), 'now-playing')).toBe('Now playing: unnamed-queue');
	});
});
