import { describe, expect, it } from 'vitest';

import type { LibraryItem } from './cache.js';
import {
	addTrack,
	createQueue,
	currentTrack,
	type QueueState,
	type Track
} from '../player/queue.js';

interface AppendResult {
	queue: QueueState;
	added: number;
	skipped: number;
}

interface SelectionModule {
	createSelection: () => string[];
	toggleSelected: (selection: readonly string[], id: unknown) => string[];
	clearSelection: (selection: readonly string[]) => string[];
	pruneSelection: (selection: readonly string[], loadedIds: readonly string[]) => string[];
	hiddenSelectedCount: (selection: readonly string[], visibleIds: readonly string[]) => number;
	appendSelection: (
		queue: QueueState,
		selection: readonly string[],
		loaded: readonly LibraryItem[]
	) => AppendResult;
	selectionCountLabel: (count: number) => string;
	appendResultLabel: (added: number, skipped: number) => string;
}

function isSelectionModule(value: unknown): value is SelectionModule {
	if (value === null || typeof value !== 'object') return false;
	const candidate = value as Record<string, unknown>;
	return (
		typeof candidate['createSelection'] === 'function' &&
		typeof candidate['toggleSelected'] === 'function' &&
		typeof candidate['clearSelection'] === 'function' &&
		typeof candidate['pruneSelection'] === 'function' &&
		typeof candidate['hiddenSelectedCount'] === 'function' &&
		typeof candidate['appendSelection'] === 'function' &&
		typeof candidate['selectionCountLabel'] === 'function' &&
		typeof candidate['appendResultLabel'] === 'function'
	);
}

const MODULE_SPECIFIER: string = './selection.js';

async function loadModule(): Promise<SelectionModule | null> {
	try {
		const loaded: unknown = await import(MODULE_SPECIFIER);
		return isSelectionModule(loaded) ? loaded : null;
	} catch {
		return null;
	}
}

async function requireModule(caseId: string): Promise<SelectionModule> {
	const mod = await loadModule();
	expect(
		mod,
		`${caseId}: selection.ts ships the locked contract (see this file's header)`
	).not.toBeNull();
	if (mod === null) throw new Error(`${caseId}: selection module missing`);
	return mod;
}

const LOADED: readonly LibraryItem[] = [
	{ id: 'row-zulu', title: 'Zulu Song', artist: 'Harbor Lights' },
	{ id: 'row-alpha', title: 'Alpha Song' },
	{ id: 'row-mike', title: 'Mike Song', artist: 'Harbor Lights' },
	{ id: 'row-bravo', title: 'Bravo Song', artist: 'Next Account' }
];

function track(id: string, title: string, artist = ''): Track {
	return { id, title, artist, streamUrl: '' };
}

describe('selection activation order', () => {

	it('SUB-U-04 reselecting appends the ID at the end', async () => {
		const mod = await requireModule('SUB-U-04');

		let selection = mod.toggleSelected(
			mod.toggleSelected(mod.toggleSelected(mod.createSelection(), 'row-mike'), 'row-zulu'),
			'row-alpha'
		);
		selection = mod.toggleSelected(selection, 'row-zulu');

		expect(mod.toggleSelected(selection, 'row-zulu')).toEqual([
			'row-mike',
			'row-alpha',
			'row-zulu'
		]);
	});

	it('SUB-U-05 toggling never duplicates: reselect removes, duplicates self-heal', async () => {
		const mod = await requireModule('SUB-U-05');

		const selected = mod.toggleSelected(mod.createSelection(), 'row-mike');
		expect(mod.toggleSelected(selected, 'row-mike')).toEqual([]);

		expect(mod.toggleSelected(['row-mike', 'row-zulu', 'row-mike'], 'row-mike')).toEqual([
			'row-zulu'
		]);
	});
});

describe('selection prune and hidden count', () => {
	it('SUB-U-09 prune drops IDs absent from the loaded snapshot, keeping order', async () => {
		const mod = await requireModule('SUB-U-09');

		expect(
			mod.pruneSelection(['row-mike', 'row-zulu', 'row-alpha'], ['row-mike', 'row-alpha'])
		).toEqual(['row-mike', 'row-alpha']);
		expect(mod.pruneSelection(['row-gone'], ['row-mike'])).toEqual([]);
	});
});

describe('selection append through queue dedupe', () => {
	it('SUB-U-13 append adds current loaded metadata in activation order', async () => {
		const mod = await requireModule('SUB-U-13');

		const { queue, added, skipped } = mod.appendSelection(
			createQueue([]),
			['row-mike', 'row-zulu', 'row-alpha'],
			LOADED
		);

		expect(added).toBe(3);
		expect(skipped).toBe(0);
		expect(queue.tracks.map((entry) => entry.id)).toEqual([
			'row-mike',
			'row-zulu',
			'row-alpha'
		]);
		expect(queue.tracks[0]).toMatchObject({
			id: 'row-mike',
			title: 'Mike Song',
			artist: 'Harbor Lights',
			streamUrl: ''
		});
		expect(queue.tracks[2]).toMatchObject({
			id: 'row-alpha',
			title: 'Alpha Song',
			artist: '',
			streamUrl: ''
		});
	});

	it('carries only a nonblank Library release into queued playback metadata', async () => {
		const mod = await requireModule('queued release');
		const { queue } = mod.appendSelection(createQueue([]), ['known', 'blank', 'missing'], [
			{ id: 'known', release: ' Fixture Album ' }, { id: 'blank', release: ' ' }, { id: 'missing' }
		]);
		expect(queue.tracks.map((track) => track.album)).toEqual(['Fixture Album', undefined, undefined]);
	});

	it('SUB-U-14 append dedupes already-queued IDs and reports added vs skipped', async () => {
		const mod = await requireModule('SUB-U-14');

		const queued = addTrack(createQueue([]), track('row-zulu', 'Zulu Song', 'Harbor Lights'));
		const { queue, added, skipped } = mod.appendSelection(
			queued,
			['row-mike', 'row-zulu', 'row-alpha'],
			LOADED
		);

		expect(added).toBe(2);
		expect(skipped).toBe(1);
		expect(queue.tracks.map((entry) => entry.id)).toEqual([
			'row-zulu',
			'row-mike',
			'row-alpha'
		]);
	});

	it('SUB-U-15 append ignores missing IDs: neither added nor skipped', async () => {
		const mod = await requireModule('SUB-U-15');

		const queue = createQueue([]);
		const result = mod.appendSelection(queue, ['row-gone', 'row-missing'], LOADED);

		expect(result.added).toBe(0);
		expect(result.skipped).toBe(0);
		expect(result.queue).toBe(queue);
		expect(result.queue.tracks).toEqual([]);

		const mixed = mod.appendSelection(queue, ['row-mike', 'row-gone'], LOADED);
		expect(mixed.added).toBe(1);
		expect(mixed.skipped).toBe(0);
		expect(mixed.queue.tracks.map((entry) => entry.id)).toEqual(['row-mike']);
	});

	it('SUB-U-16 append preserves every existing entry, order and current ID', async () => {
		const mod = await requireModule('SUB-U-16');

		let queue = createQueue([]);
		queue = addTrack(queue, track('row-bravo', 'Bravo Song', 'Next Account'));
		queue = addTrack(queue, track('row-zulu', 'Zulu Song', 'Harbor Lights'));
		const beforeIds = queue.tracks.map((entry) => entry.id);
		const beforeCurrent = currentTrack(queue)?.id;

		const { queue: next, added, skipped } = mod.appendSelection(
			queue,
			['row-mike', 'row-alpha'],
			LOADED
		);

		expect(added).toBe(2);
		expect(skipped).toBe(0);
		expect(next.tracks.map((entry) => entry.id)).toEqual([
			...beforeIds,
			'row-mike',
			'row-alpha'
		]);
		expect(currentTrack(next)?.id).toBe(beforeCurrent);
		expect(next.currentIndex).toBe(queue.currentIndex);
	});

	it('SUB-U-19 append never mutates the queue, selection or loaded inputs', async () => {
		const mod = await requireModule('SUB-U-19');

		const queue = addTrack(createQueue([]), track('row-zulu', 'Zulu Song', 'Harbor Lights'));
		const selection = ['row-mike', 'row-alpha'];
		const loaded = [...LOADED];
		const beforeQueue = JSON.stringify(queue);
		const beforeSelection = JSON.stringify(selection);
		const beforeLoaded = JSON.stringify(loaded);

		const result = mod.appendSelection(queue, selection, loaded);

		expect(result.added).toBe(2);
		expect(JSON.stringify(queue)).toBe(beforeQueue);
		expect(JSON.stringify(selection)).toBe(beforeSelection);
		expect(JSON.stringify(loaded)).toBe(beforeLoaded);
		expect(result.queue).not.toBe(queue);
		expect(result.queue.tracks).not.toBe(queue.tracks);
	});

	it('SUB-U-20 an empty queue selects its first added ID with a metadata-only URL', async () => {
		const mod = await requireModule('SUB-U-20');

		const { queue } = mod.appendSelection(createQueue([]), ['row-alpha'], LOADED);

		expect(queue.currentIndex).toBe(0);
		expect(currentTrack(queue)?.id).toBe('row-alpha');
		expect(queue.tracks[0]?.streamUrl).toBe('');
	});
});
