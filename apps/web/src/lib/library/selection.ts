/**
 * Explicit library-subset selection: pure, page-local helpers.
 *
 * The library page keeps an ordered `string[]` of stable track IDs in
 * checkbox activation order: no duplicates, no empty/non-string entries.
 * IDs compare exactly (case-sensitive), matching the keyed list and the
 * snapshot dedupe discipline. All helpers are pure: no storage, network,
 * clock or randomness, and no `window` required.
 */

import type { LibraryItem } from './cache.js';
import { libraryArt } from './art.js';
import { displayArtist, displayTitle } from './order.js';
import { addTrack, type QueueState } from '../player/queue.js';

export interface SelectionAppendResult {
	queue: QueueState;
	added: number;
	skipped: number;
}

/** A fresh empty selection. */
export function createSelection(): string[] {
	return [];
}

function isValidId(id: unknown): id is string {
	return typeof id === 'string' && id.length > 0;
}

/**
 * Toggle one ID: a present ID is removed (all occurrences, so duplicate
 * inputs self-heal); an absent ID is appended at the end. An invalid `id`
 * is a no-op returning the same reference. Changes return a new array;
 * the input is never mutated.
 */
export function toggleSelected(selection: readonly string[], id: unknown): string[] {
	if (!isValidId(id)) return selection as string[];
	if ((selection as readonly unknown[]).includes(id)) {
		return (selection as readonly unknown[]).filter((entry) => entry !== id) as string[];
	}
	return [...selection, id];
}

/**
 * Shift+click / Shift+Space: additively select the contiguous run of
 * `displayedIds` between `anchorId` and `focusId` (either direction).
 * Existing entries stay untouched and in place; each run ID not already
 * selected appends in displayed-ascending order. Anchor and focus resolve
 * by first displayed occurrence; non-string/empty displayed entries are
 * ignored. An unusable focus (invalid or not displayed) is a no-op, so
 * hidden rows are never touched. A missing anchor (null, invalid, or not
 * displayed) degrades to `toggleSelected(selection, focusId)`: the honest
 * reset after Clear, purge or an anchor prune. A run that adds nothing
 * returns the same reference. Inputs are never mutated.
 */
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

/**
 * Select displayed IDs without dropping hidden selections: existing valid
 * IDs keep activation order, new IDs append in displayed order. Exact
 * membership, first occurrence wins; invalid entries in either input are
 * ignored. Inputs are never mutated, and no undisplayed ID is added.
 */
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

/** Empty the selection; the input is never mutated. */
export function clearSelection(selection: readonly string[]): string[] {
	void selection;
	return [];
}

/**
 * Keep selected IDs present in `loadedIds` (exact match, duplicates in
 * `loadedIds` ignored), preserving activation order — never loaded order.
 * Drops non-string/empty entries from the selection. A no-op (nothing
 * dropped, nothing sanitized) returns the same reference; otherwise a new
 * array. Inputs are never mutated.
 */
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

/**
 * Project `items` to the rows whose ID is selected: exact case-sensitive
 * membership, input-list order (never activation order), the same row
 * references in a new array. Unknown/pruned, duplicate, non-string and
 * empty selected entries contribute nothing; loaded rows sharing a
 * selected ID all survive (dedupe stays the append path's job). Pure and
 * nonmutating, so the library page composes it with the existing find
 * and ordering steps as the single Selected-only projection.
 */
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

/** Count valid selected IDs absent from `visibleIds` (exact match). */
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

/**
 * Append current loaded metadata for the selection in activation order
 * through the existing queue dedupe semantics (first loaded occurrence
 * wins; already-queued IDs are skipped, never duplicated). Missing IDs
 * are ignored — neither added nor counted as skipped. New tracks carry
 * display metadata (including a known album) and an empty stream URL.
 * Existing entries, order and current track are preserved; an empty queue
 * selects its first added ID under current queue semantics. Returns
 * `{ queue, added, skipped }`; when `added` is 0 the same queue
 * reference returns. Duplicate selection inputs append once (first
 * occurrence). Inputs are never mutated.
 */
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

/** `${count} selected` for a finite integer `count >= 0`, else `0 selected`. */
export function selectionCountLabel(count: number): string {
	const valid = typeof count === 'number' && Number.isInteger(count) && count >= 0;
	return `${valid ? count : 0} selected`;
}

/** `Added <a> <track|tracks> (<s> already queued)` with exact plural. */
export function appendResultLabel(added: number, skipped: number): string {
	return `Added ${added} ${added === 1 ? 'track' : 'tracks'} (${skipped} already queued)`;
}
