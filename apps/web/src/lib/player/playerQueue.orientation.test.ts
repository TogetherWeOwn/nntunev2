import { describe, expect, it } from 'vitest';
import { render } from 'svelte/server';
import PlayerQueue from './PlayerQueue.svelte';
import { createQueue, type QueueState, type Track } from './queue.js';

function track(id: string, title: string): Track {
	return { id, title, artist: 'Orientation Band', streamUrl: `/test-audio/${id}`, artworkUrl: null };
}

const MANGO = track('orientation-mango', 'Mango Season');
const APPLE = track('orientation-apple', 'Apple Cart');
const ZEBRA = track('orientation-zebra', 'Zebra Crossing');
const KIWI = track('orientation-kiwi', 'Kiwi Stand');
const TRACKS = [MANGO, APPLE, ZEBRA];

function state(tracks: Track[], currentIndex: number): QueueState {
	return { ...createQueue(tracks), currentIndex };
}

function renderQueue(value: QueueState): string {
	return render(PlayerQueue, { props: { state: value } }).body;
}

function hook(body: string, testId: string): string | null {
	const opening = new RegExp(`<([a-zA-Z][\\w-]*)\\b[^>]*data-testid="${testId}"[^>]*>`).exec(body);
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
	return (markup ?? '').replace(/<[^>]*>/g, ' ').replace(/\s+/g, ' ').trim();
}

function itemTags(body: string): string[] {
	return [...body.matchAll(/<[a-zA-Z][^>]*data-testid="queue-item"[^>]*>/g)].map((m) => m[0]);
}

function currentIds(body: string): (string | null)[] {
	return itemTags(body)
		.filter((tag) => /aria-current="true"/.test(tag))
		.map((tag) => tag.match(/data-track-id="([^"]+)"/)?.[1] ?? null);
}

function summary(body: string): string {
	const element = hook(body, 'queue-position');
	expect(element, 'visible read-only queue selection summary is missing').not.toBeNull();
	expect(text(element)).toMatch(/queue selection/i);
	return text(element);
}

const VALID_CASES = [
	{ id: 'QO-U01 singleton', value: state([MANGO], 0), position: 'Track 1 of 1', upcoming: '0 upcoming', selected: ['orientation-mango'] },
	{ id: 'QO-U02 first', value: state(TRACKS, 0), position: 'Track 1 of 3', upcoming: '2 upcoming', selected: ['orientation-mango'] },
	{ id: 'QO-U03 middle', value: state(TRACKS, 1), position: 'Track 2 of 3', upcoming: '1 upcoming', selected: ['orientation-apple'] },
	{ id: 'QO-U04 end', value: state(TRACKS, 2), position: 'Track 3 of 3', upcoming: '0 upcoming', selected: ['orientation-zebra'] }
];

describe('queue orientation — independent count and state contract', () => {
	it.each(VALID_CASES)('$id reports the selection, total and strictly subsequent tracks', ({ value, position, upcoming, selected }) => {
		const body = renderQueue(value);
		const label = summary(body);
		expect(label).toMatch(new RegExp(`\\b${position}\\b`));
		expect(label).toMatch(new RegExp(`\\b${upcoming}\\b`));
		expect(label).not.toMatch(/now playing|audible|is playing/i);
		expect(currentIds(body)).toEqual(selected);
	});

	it.each([
		{ id: 'QO-U07 negative', index: -1 },
		{ id: 'QO-U08 past end', index: 3 },
		{ id: 'QO-U09 fractional', index: 1.5 },
		{ id: 'QO-U10 NaN', index: Number.NaN },
		{ id: 'QO-U11 infinite', index: Number.POSITIVE_INFINITY }
	])('$id index is not clamped or advertised as a selected track', ({ index }) => {
		const body = renderQueue(state(TRACKS, index));
		const label = summary(body);
		expect(label).toMatch(/no track selected/i);
		expect(label).toMatch(/\b3 tracks\b/);
		expect(label).not.toMatch(/Track \S+ of|-[0-9]|NaN|Infinity|undefined/);
		expect(currentIds(body)).toEqual([]);
	});

	it('QO-U13 summary is outside the unchanged now-playing live region on append/reorder/remove', () => {
		const apple = { ...APPLE, artist: 'Orchard Band' };
		const before = renderQueue(state([MANGO, apple, ZEBRA], 1));
		const announcement = hook(before, 'now-playing');
		expect(announcement).not.toBeNull();
		expect(text(announcement)).toBe('Now playing: Apple Cart — Orchard Band');
		for (const { value, expected } of [
			{ value: state([MANGO, apple, ZEBRA, KIWI], 1), expected: 'Queue selection: Track 2 of 4, 2 upcoming' },
			{ value: state([ZEBRA, MANGO, apple], 2), expected: 'Queue selection: Track 3 of 3, 0 upcoming' },
			{ value: state([apple, ZEBRA], 0), expected: 'Queue selection: Track 1 of 2, 1 upcoming' }
		]) {
			const body = renderQueue(value);
			expect(summary(body)).toBe(expected);
			expect(text(hook(body, 'now-playing'))).toBe(text(announcement));
			expect(announcement).not.toContain('queue-position');
			expect(text(announcement)).not.toMatch(/upcoming|Track \d+ of|queue selection/i);
		}
	});
});
