import type { LibraryItem } from './cache.js';
import { libraryArt } from './art.js';
import { displayArtist, displayTitle } from './order.js';
import { addTrack, type QueueState } from '../player/queue.js';

export interface SelectionAppendResult {
	queue: QueueState;
	added: number;
	skipped: number;
}

export function createSelection(): string[] {
	return [];
}

function isValidId(id: unknown): id is string {
	return typeof id === 'string' && id.length > 0;
}

export function toggleSelected(selection: readonly string[], id: unknown): string[] {
	if (!isValidId(id)) return selection as string[];
	if ((selection as readonly unknown[]).includes(id)) {
		return (selection as readonly unknown[]).filter((entry) => entry !== id) as string[];
	}
	return [...selection, id];
}

export function selectRange(
	selection: readonly string[],
	displayedIds: readonly string[],
	anchorId: string | null,
	focusId: unknown
): string[] {
	if (!isValidId(focusId)) return selection as string[];
	const displayed = displayedIds as readonly unknown[];
	const focusIndex = displayed.indexOf(focusId);
	if (focusIndex < 0) return selection as string[];
	const anchorIndex = isValidId(anchorId) ? displayed.indexOf(anchorId) : -1;
	if (anchorIndex < 0) return toggleSelected(selection, focusId);
	const selected = new Set<unknown>(selection);
	const added: string[] = [];
	const from = Math.min(anchorIndex, focusIndex);
	const to = Math.max(anchorIndex, focusIndex);
	for (let index = from; index <= to; index += 1) {
		const id = displayed[index];
		if (!isValidId(id) || selected.has(id)) continue;
		selected.add(id);
		added.push(id);
	}
	if (added.length === 0) return selection as string[];
	return [...selection, ...added];
}

export function selectAllDisplayed(
	selection: readonly string[],
	displayedIds: readonly string[]
): string[] {
	const selected = new Set<string>();
	for (const ids of [selection, displayedIds]) {
		for (const id of ids) {
			if (isValidId(id)) selected.add(id);
		}
	}
	return [...selected];
}

export function clearSelection(selection: readonly string[]): string[] {
	void selection;
	return [];
}

export function pruneSelection(
	selection: readonly string[],
	loadedIds: readonly string[]
): string[] {
	const loaded = new Set<string>();
	for (const id of loadedIds) {
		if (isValidId(id)) loaded.add(id);
	}
	const kept: string[] = [];
	let changed = false;
	for (const entry of selection as readonly unknown[]) {
		if (!isValidId(entry) || !loaded.has(entry)) {
			changed = true;
			continue;
		}
		kept.push(entry);
	}
	if (!changed) return selection as string[];
	return kept;
}

export function selectSelectedItems(
	items: readonly LibraryItem[],
	selectedIds: readonly string[]
): LibraryItem[] {
	const selected = new Set<string>();
	for (const entry of selectedIds as readonly unknown[]) {
		if (isValidId(entry)) selected.add(entry);
	}
	return items.filter((item) => selected.has(item.id));
}

export function hiddenSelectedCount(
	selection: readonly string[],
	visibleIds: readonly string[]
): number {
	const visible = new Set<string>();
	for (const id of visibleIds) {
		if (isValidId(id)) visible.add(id);
	}
	let hidden = 0;
	for (const entry of selection as readonly unknown[]) {
		if (!isValidId(entry)) continue;
		if (!visible.has(entry)) hidden += 1;
	}
	return hidden;
}

export function appendSelection(
	queue: QueueState,
	selection: readonly string[],
	loaded: readonly LibraryItem[]
): SelectionAppendResult {
	const byId = new Map<string, LibraryItem>();
	for (const item of loaded) {
		if (!byId.has(item.id)) byId.set(item.id, item);
	}
	let next = queue;
	let added = 0;
	let skipped = 0;
	const seen = new Set<string>();
	for (const entry of selection as readonly unknown[]) {
		if (!isValidId(entry) || seen.has(entry)) continue;
		seen.add(entry);
		const item = byId.get(entry);
		if (!item) continue;
		if (next.tracks.some((track) => track.id === entry)) {
			skipped += 1;
			continue;
		}
		const album = typeof item.release === 'string' ? item.release.trim() : '';
		const artworkUrl = libraryArt(item, 500);
		next = addTrack(next, {
			id: item.id,
			title: displayTitle(item),
			...(typeof item.title !== 'string' || !item.title.trim() ? { titleIsFallback: true } : {}),
			artist: displayArtist(item) ?? '',
			...(album ? { album } : {}),
			...(artworkUrl ? { artworkUrl } : {}),
			...(typeof item.duration_ms === 'number' && item.duration_ms > 0 ? { durationMs: item.duration_ms } : {}),
			streamUrl: ''
		});
		added += 1;
	}
	return { queue: next, added, skipped };
}

export function selectionCountLabel(count: number): string {
	const valid = typeof count === 'number' && Number.isInteger(count) && count >= 0;
	return `${valid ? count : 0} selected`;
}

export function appendResultLabel(added: number, skipped: number): string {
	return `Added ${added} ${added === 1 ? 'track' : 'tracks'} (${skipped} already queued)`;
}
