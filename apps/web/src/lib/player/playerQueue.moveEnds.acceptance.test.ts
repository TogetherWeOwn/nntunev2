import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import { createQueue, type QueueState, type Track } from './queue.js';

function track(id: string, title: string): Track {
	return { id, title, artist: 'Move Ends Band', streamUrl: `/test-audio/${id}`, artworkUrl: null };
}

const MANGO = track('moveends-mango', 'Mango Season');
const APPLE = track('moveends-apple', 'Apple Cart');
const ZEBRA = track('moveends-zebra', 'Zebra Crossing');

function state(tracks: Track[], currentIndex: number): QueueState {
	return { ...createQueue(tracks), currentIndex };
}

function renderQueue(value: QueueState): string {
	return render(PlayerQueue, { props: { state: value } }).body;
}

interface RowBlock {
	id: string;
	html: string;
}

function rowBlocks(body: string): RowBlock[] {
	const blocks: RowBlock[] = [];
	const pattern = /<li\b[^>]*data-testid="queue-item"[^>]*>([\s\S]*?)<\/li>/g;
	for (let match = pattern.exec(body); match; match = pattern.exec(body)) {
		const id = match[0].match(/data-track-id="([^"]+)"/)?.[1] ?? '';
		blocks.push({ id, html: match[0] });
	}
	return blocks;
}

function rowById(body: string, id: string): string {
	const row = rowBlocks(body).find((block) => block.id === id);
	expect(row, `queue row for track ${id} must render`).toBeDefined();
	return row!.html;
}

type ButtonState = 'enabled' | 'disabled' | 'absent';

function buttonState(rowHtml: string, label: string): ButtonState {
	const escaped = label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
	const pattern = new RegExp(`<button\\b[^>]*aria-label="${escaped}"[^>]*>`);
	const tag = rowHtml.match(pattern)?.[0];
	if (!tag) return 'absent';
	return /\bdisabled\b/.test(tag) ? 'disabled' : 'enabled';
}

function topLabel(title: string): string {
	return `Move ${title} to top`;
}

function bottomLabel(title: string): string {
	return `Move ${title} to bottom`;
}

describe('queue panel move-to-end buttons (acceptance)', () => {
	it('QTOP-P-01 exposes both end actions, enabled, on a middle row', () => {
		const row = rowById(renderQueue(state([MANGO, APPLE, ZEBRA], 0)), APPLE.id);

		expect(buttonState(row, topLabel(APPLE.title))).toBe('enabled');
		expect(buttonState(row, bottomLabel(APPLE.title))).toBe('enabled');
	});

	it('QTOP-P-02 disables or hides top on the first row while bottom stays enabled', () => {
		for (const currentIndex of [0, 1]) {
			const row = rowById(renderQueue(state([MANGO, APPLE, ZEBRA], currentIndex)), MANGO.id);

			expect(['disabled', 'absent']).toContain(buttonState(row, topLabel(MANGO.title)));
			expect(buttonState(row, bottomLabel(MANGO.title))).toBe('enabled');
		}
	});
});
