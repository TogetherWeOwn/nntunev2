import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import { createQueue, currentTrack, nextTrack, selectTrack, type Track } from './queue.js';

const TRACKS: Track[] = [
	{ id: 'pick-zulu', title: 'Zulu Song', artist: 'Pick Band', streamUrl: '', artworkUrl: null },
	{ id: 'pick-alpha', title: 'Alpha Song', artist: 'Pick Band', streamUrl: '', artworkUrl: null },
	{ id: 'pick-mike', title: 'Mike Song', artist: 'Pick Band', streamUrl: '', artworkUrl: null }
];

function currentIds(body: string) {
	return [...body.matchAll(/<[^>]+data-testid="queue-item"[^>]*>/g)]
		.filter(([tag]) => /aria-current="true"/.test(tag))
		.map(([tag]) => tag.match(/data-track-id="([^"]+)"/)?.[1]);
}

/**
 * SSR button text extraction (test-only; the result feeds assertions, never rendering).
 * A `<...>`-span scanner instead of a tag-stripping `replace` call, which CodeQL
 * flags as `js/incomplete-multi-character-sanitization`. Semantics match the old
 * tag-stripping pattern exactly: a `<` is dropped only together with everything up
 * to the next `>`; a `<` with no later `>` is kept.
 */
function textContent(html: string) {
	let text = '';
	let rest = html;
	for (;;) {
		const open = rest.indexOf('<');
		if (open === -1) return text + rest;
		const close = rest.indexOf('>', open + 1);
		if (close === -1) return text + rest;
		text += rest.slice(0, open);
		rest = rest.slice(close + 1);
	}
}

function selectButtons(body: string) {
	return [...body.matchAll(/<button\b([^>]*)>([\s\S]*?)<\/button>/g)]
		.filter(([, attrs, content]) => /aria-label="Select [^"]+"/.test(attrs!) || /^Select\s/.test(textContent(content!).trim()));
}

function frozenQueue() {
	const value = { ...createQueue(TRACKS), currentIndex: 1 };
	value.tracks.forEach(Object.freeze);
	Object.freeze(value.tracks);
	return Object.freeze(value);
}

describe('PICK state transitions and shared component contract', () => {
	it.each([
		{ id: 'PICK-U01', index: 0, selected: 'pick-zulu', next: 'pick-alpha' },
		{ id: 'PICK-U02', index: 1, selected: 'pick-alpha', next: 'pick-mike' },
		{ id: 'PICK-U03', index: 2, selected: 'pick-mike', next: 'pick-mike' }
	])('$id selects the original coordinate without arranging or mutating tracks', ({ index, selected, next }) => {
		const before = frozenQueue();
		const result = selectTrack(before, index);
		expect(result.currentIndex).toBe(index);
		expect(currentTrack(result)?.id).toBe(selected);
		expect(result.tracks.map((track) => track.id)).toEqual(['pick-zulu', 'pick-alpha', 'pick-mike']);
		expect(result.tracks).toBe(before.tracks);
		expect(before.currentIndex).toBe(1);
		expect(currentIds(render(PlayerQueue, { props: { state: result } }).body)).toEqual([selected]);
		expect(currentTrack(nextTrack(result))?.id).toBe(next);
	});

	it.each([
		{ id: 'PICK-U04', index: -1 },
		{ id: 'PICK-U05', index: 3 },
		{ id: 'PICK-U06', index: 0.5 },
		{ id: 'PICK-U07', index: Number.NaN },
		{ id: 'PICK-U08', index: Number.POSITIVE_INFINITY },
		{ id: 'PICK-U09', index: Number.NEGATIVE_INFINITY },
		{ id: 'PICK-U10', index: Number.MAX_SAFE_INTEGER }
	])('$id rejects an invalid coordinate instead of selecting another track', ({ index }) => {
		const before = frozenQueue();
		expect(selectTrack(before, index)).toBe(before);
		expect(currentTrack(before)?.id).toBe('pick-alpha');
	});

	it('PICK-U13 an available host callback exposes a native metadata Select button per row', () => {
		const props = { state: frozenQueue(), onselect: (_index: number) => {} };
		const body = render(PlayerQueue, { props }).body;
		const buttons = selectButtons(body);
		expect(buttons, 'missing host-owned direct-selection controls').toHaveLength(3);
		const rows = [...body.matchAll(/<li\b[^>]*data-track-id="([^"]+)"[^>]*>([\s\S]*?)<\/li>/g)];
		expect(rows.map(([, id, content]) => ({
			id,
			labels: selectButtons(content ?? '').map(([, attrs]) => attrs?.match(/aria-label="([^"]+)"/)?.[1])
		}))).toEqual([
			{ id: 'pick-zulu', labels: ['Select Zulu Song'] },
			{ id: 'pick-alpha', labels: ['Select Alpha Song'] },
			{ id: 'pick-mike', labels: ['Select Mike Song'] }
		]);
		for (const button of buttons) {
			expect(button[1]).toMatch(/type="button"/);
			expect(button[0]).not.toMatch(/play now|stream available|is playing/i);
		}
	});

	it('PICK-U14 without a host callback no enabled inert Select action is rendered', () => {
		const buttons = selectButtons(render(PlayerQueue, { props: { state: frozenQueue() } }).body);
		for (const [, attrs] of buttons) expect(attrs).toMatch(/\sdisabled(?:\s|=|$)/);
	});
});
