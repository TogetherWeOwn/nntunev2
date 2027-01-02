import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import {
	
	createQueue,
	removeTrack,
	type QueueState,
	type Track
} from './queue.js';

function track(id: string, title: string): Track {
	return {
		id,
		title,
		artist: 'Recovery Band',
		streamUrl: `/test-audio/${id}`,
		artworkUrl: null
	};
}

const MANGO = track('recovery-mango', 'Mango Season');
const APPLE = track('recovery-apple', 'Apple Cart');
const ZEBRA = track('recovery-zebra', 'Zebra Crossing');
const TRACKS = [MANGO, APPLE, ZEBRA];

function state(tracks: Track[], currentIndex: number): QueueState {
	return { ...createQueue(tracks), currentIndex };
}

function renderQueue(value: QueueState, announcement = ''): string {
	return render(PlayerQueue, { props: { state: value, announcement } }).body;
}

function hook(body: string, testId: string): string | null {
	const opening = new RegExp(`<([a-zA-Z][\\w-]*)\\b[^>]*data-testid="${testId}"[^>]*>`).exec(
		body
	);
	if (!opening) return null;
	const tags = new RegExp(`</?${opening[1]}\\b[^>]*>`, 'g');
	tags.lastIndex = opening.index + opening[0].length;
	let depth = 1;
	for (let next = tags.exec(body); next; next = tags.exec(body)) {
		depth += next[0].startsWith('</') ? -1 : 1;
		if (depth === 0) return body.slice(opening.index, tags.lastIndex);
	}
	return null;
}

function text(markup: string | null): string {
	return (markup ?? '')
		.replace(/<[^>]*>/g, ' ')
		.replace(/\s+/g, ' ')
		.trim();
}

function tagOf(markup: string): string {
	return markup.match(/^<([a-zA-Z][\w-]*)[\s>]/)?.[1] ?? '';
}

function openingTag(markup: string): string {
	return markup.slice(0, markup.indexOf('>') + 1);
}

function tabindexOf(opening: string): string | null {
	return opening.match(/tabindex="([^"]*)"/)?.[1] ?? null;
}

interface NamedButton {
	label: string;
	type: string | null;
	tabindex: string | null;
	disabled: boolean;
}

function buttons(body: string): NamedButton[] {
	const found: NamedButton[] = [];
	for (const match of body.matchAll(/<button\b([^>]*)>([\s\S]*?)<\/button>/g)) {
		const attrs = match[1] ?? '';
		const inner = (match[2] ?? '')
			.replace(/<[^>]*>/g, ' ')
			.replace(/\s+/g, ' ')
			.trim();
		found.push({
			label: attrs.match(/aria-label="([^"]*)"/)?.[1] ?? inner,
			type: attrs.match(/type="([^"]*)"/)?.[1] ?? null,
			tabindex: tabindexOf(attrs),
			disabled: /\bdisabled\b/.test(attrs)
		});
	}
	return found;
}

function expectEmptyTarget(body: string): void {
	const target = hook(body, 'queue-empty-focus');
	expect(target, 'stable empty-queue focus target (queue-empty-focus) is missing').not.toBeNull();
	const opening = openingTag(target!);
	expect(tagOf(target!)).not.toMatch(/^(button|a|input|select|textarea)$/i);
	expect(target!).not.toMatch(/role="button"/);
	expect(tabindexOf(opening)).toBe('-1');
	expect(opening).not.toMatch(/\bautofocus\b/);
	const label = text(target);
	expect(label.length).toBeGreaterThan(0);
	expect(label).toMatch(/queue|empty|clear/i);
}

describe('remove/clear focus recovery — component markup contract', () => {
	it('QF-U01 every row exposes a native Remove control naming its own track', () => {
		const body = renderQueue(state(TRACKS, 0));
		const removes = buttons(body).filter((button) => button.label.startsWith('Remove '));

		expect(removes.map((button) => button.label)).toEqual([
			'Remove Mango Season from queue',
			'Remove Apple Cart from queue',
			'Remove Zebra Crossing from queue'
		]);
		for (const remove of removes) {
			expect(remove.type).toBe('button');
			expect(remove.tabindex).toBeNull();
			expect(remove.disabled).toBe(false);
		}
		expect(body).not.toMatch(/<a\b[^>]*aria-label="Remove /);
		expect(body.match(/data-testid="queue-announcement"/g) ?? []).toHaveLength(1);
	});

	it('QF-U03 removing the sole track re-renders to the empty focus target', () => {
		const after = removeTrack(state([MANGO], 0), 0);
		expect(after.tracks).toEqual([]);
		expect(after.currentIndex).toBe(-1);

		expectEmptyTarget(renderQueue(after));
	});

	it('QF-U04 Clear queue stays a native button, enabled exactly when rows survive', () => {
		const after = removeTrack(state(TRACKS, 2), 2);
		expect(after.tracks).toEqual([MANGO, APPLE]);

		for (const value of [state(TRACKS, 0), after, createQueue([])]) {
			const body = renderQueue(value);
			const clear = buttons(body).filter((button) => button.label === 'Clear queue');
			expect(clear).toHaveLength(1);
			expect(clear[0]!.type).toBe('button');
			expect(clear[0]!.tabindex).toBeNull();
			expect(clear[0]!.disabled).toBe(value.tracks.length === 0);
		}
	});
});
