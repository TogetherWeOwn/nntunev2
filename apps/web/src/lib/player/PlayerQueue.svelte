<script lang="ts">
	import { tick } from 'svelte';
	import { currentTrack, type QueueState, type Track } from './queue.js';
	import { matchesQueueQuery } from './queueFilter.js';
	import TrackLikeButton from '../library/TrackLikeButton.svelte';
	import type { TrackLikeControls } from '../library/track-like-controls.js';
	import { pruneSelection, selectRange, selectAllDisplayed, toggleSelected } from '../library/selection.js';
	import Icon from '../design/Icon.svelte';
	import { formatDuration } from '../format.js';
	import Artwork from './Artwork.svelte';
	import ShuffleUpcoming from './ShuffleUpcoming.svelte';
	import QueueFilter from './QueueFilter.svelte';
	import ContextMenu from '../interactions/ContextMenu.svelte';
	import { pointerQueueDrag } from '../interactions/pointer-queue-drag.js';
	import { addToPlaylistAction } from '../library/playlist-menu.js';
	import { recordingIds } from '../library/playlist-rows.js';
	import { contextMenu, menuAt, type MenuRequest, type MenuAction } from '../interactions/context-menu.js';
	import { activeTrackDrag, droppedTrackDrag, startTrackDrag, endTrackDrag } from '../interactions/track-drag.js';

	interface Props {
		state: QueueState;
		panel?: boolean;
		onnext?: () => void;
		onshuffle?: () => void;
		radioActive?: boolean;
		onmove?: (from: number, to: number) => void;
		oninsert?: (ids: readonly string[], beforeId: string | null) => void;
		interactionsUnavailable?: boolean;
		onmenufocusfallback?: () => void;
		onreorder?: (ids: readonly string[], beforeId: string | null) => void;
		onplaynextids?: (ids: readonly string[]) => void;
		onremoveids?: (ids: readonly string[]) => void;
		onplaynow?: (index: number) => void;
		onplaynext?: (index: number) => void;
		onremove?: (index: number) => void;
		onclear?: () => void;
		favoriteIds?: ReadonlySet<string>;
		ontogglefavorite?: (id: string) => void;
		onfavoriteids?: (ids: readonly string[], remove: boolean) => void;
		likeControls?: TrackLikeControls;
		rowActions?: (track: Track) => { label: string; run: () => void }[];
		onselect?: (index: number) => void;
		oncopylink?: (id: string) => void;
		onkeepcurrentandupcoming?: () => void;
		onclearupcoming?: () => void;
		announcement?: string;
		announcementVersion?: number;
		filterQuery?: string;
		liveRegions?: boolean;
		confirmDestructive?: boolean;
		confirmGeneration?: number;
	}

	// Renamed locally: a `state` binding would shadow the `$state` rune.
	let {
		state: queue,
		panel = false,
		onnext,
		onshuffle,
		radioActive = false,
		onmove,
		oninsert,
		interactionsUnavailable = false,
		onmenufocusfallback,
		onreorder,
		onplaynextids,
		onremoveids,
		onplaynow,
		onplaynext,
		onremove,
		onclear,
		onselect,
		oncopylink,
		favoriteIds = new Set<string>(),
		ontogglefavorite,
		onfavoriteids,
		likeControls,
		rowActions,
		onkeepcurrentandupcoming,
		onclearupcoming,
		announcement = '',
		announcementVersion = 0,
		filterQuery = $bindable(''),
		liveRegions = true,
		confirmDestructive = false,
		confirmGeneration = 0
	}: Props = $props();

	const confirmId = $props.id();

	let current = $derived(currentTrack(queue));

	let selectedIndex = $derived(
		Number.isInteger(queue.currentIndex) &&
			queue.currentIndex >= 0 &&
			queue.currentIndex < queue.tracks.length
			? queue.currentIndex
			: -1
	);

	let trackCount = $derived(queue.tracks.length);
	let upcoming = $derived(selectedIndex < 0 ? 0 : trackCount - selectedIndex - 1);

	const dragVersion = $derived({ queue, confirmGeneration, interactionsUnavailable });
	let menuHeading: HTMLHeadingElement | null = $state(null);
	let list: HTMLOListElement | null = $state(null);
	let emptyTarget: HTMLElement | null = $state(null);
	let filterEmptyTarget: HTMLElement | null = $state(null);
	let revealCurrentButtonEl: HTMLButtonElement | null = $state(null);

	function currentRowElement(): HTMLElement | null {
		return (
			list?.querySelector<HTMLElement>('[data-testid="queue-item"][aria-current="true"]') ?? null
		);
	}

	function survivorId(
		beforeIds: string[],
		removedId: string | undefined,
		current: Set<string>
	): string | null {
		const at = removedId === undefined ? -1 : beforeIds.indexOf(removedId);
		return beforeIds.slice(at + 1).find((id) => current.has(id)) ??
			beforeIds.slice(0, Math.max(0, at)).reverse().find((id) => current.has(id)) ?? null;
	}

	function focusRemoveFor(trackId: string): boolean {
		return focusRowControl(trackId, 'button[aria-label^="Remove "]');
	}

	function focusRowControl(trackId: string, selector: string): boolean {
		const rows = list?.querySelectorAll('[data-testid="queue-item"]') ?? [];
		for (const row of rows) {
			if (row.getAttribute('data-track-id') !== trackId) continue;
			const remove = row.querySelector<HTMLButtonElement>(selector);
			if (!remove) return false;
			remove.focus({ preventScroll: true });
			remove.scrollIntoView({ block: 'nearest', behavior: 'instant' });
			return true;
		}
		return false;
	}

	function focusEmptyTarget(): void {
		if (!emptyTarget) return;
		emptyTarget.focus({ preventScroll: true });
		emptyTarget.scrollIntoView({ block: 'nearest', behavior: 'instant' });
	}

	function focusFilterEmptyTarget(): boolean {
		if (!filterEmptyTarget) return false;
		filterEmptyTarget.focus({ preventScroll: true });
		filterEmptyTarget.scrollIntoView({ block: 'nearest', behavior: 'instant' });
		return true;
	}

	function focusStranded(heldFocus: boolean, button: EventTarget | null): boolean {
		if (!heldFocus) return false;
		const active = document.activeElement;
		if (active === null || active === document.body) return true;
		// A control its own action disabled keeps focus until the browser's next rendering step, then drops to body.
		return (
			button instanceof HTMLButtonElement && button.disabled && active === button
		);
	}

	async function reportMove(button: HTMLButtonElement, from: number, to: number): Promise<void> {
		const heldFocus = document.activeElement === button;
		const generation = confirmGeneration;
		onmove?.(from, to);
		await tick();
		// Moving a keyed row can detach and reinsert its focused control.
		if (generation !== confirmGeneration || !button.isConnected || !focusStranded(heldFocus, button)) return;
		if (!button.disabled) {
			focusVisible(button);
			return;
		}
		const row = button.closest('[data-testid="queue-item"]');
		focusVisible(row?.querySelector<HTMLButtonElement>('button[data-queue-step]:enabled') ?? null);
	}

	async function reportRemove(event: Event, index: number): Promise<void> {
		const button = event.currentTarget;
		const heldFocus = button instanceof HTMLElement && document.activeElement === button;
		const removedId = queue.tracks[index]?.id;
		const beforeIds = visibleEntries.map((entry) => entry.track.id);
		onremove?.(index);
		await tick();
		if (!focusStranded(heldFocus, button)) return;
		const current = new Set<string>();
		for (const row of list?.querySelectorAll('[data-testid="queue-item"]') ?? []) {
			const id = row.getAttribute('data-track-id');
			if (id !== null) current.add(id);
		}
		const target = survivorId(beforeIds, removedId, current);
		if (target !== null && focusRemoveFor(target)) return;
		if (queue.tracks.length > 0 && focusFilterEmptyTarget()) return;
		focusEmptyTarget();
	}

	async function reportClear(event: Event): Promise<void> {
		const button = event.currentTarget;
		const heldFocus = button instanceof HTMLElement && document.activeElement === button;
		onclear?.();
		await tick();
		if (!focusStranded(heldFocus, button)) return;
		focusEmptyTarget();
	}

	let pending: 'clear' | 'trim' | null = $state(null);
	let pendingTrigger: HTMLButtonElement | null = null;
	let pendingAction: (() => void) | undefined = $state();
	let pendingGeneration = $state(0);
	let confirmEl: HTMLFieldSetElement | null = $state(null);
	let cancelButtonEl: HTMLButtonElement | null = $state(null);
	let cancelNote = $state('');
	let cancelNoteVersion = $state(0);

	let pendingValid = $derived(
		confirmDestructive && pendingGeneration === confirmGeneration &&
		(pending === 'clear'
			? trackCount > 0 && onclear !== undefined && pendingAction === onclear
			: pending === 'trim' && upcoming > 0 && onclearupcoming !== undefined && pendingAction === onclearupcoming)
	);

	/** A disabled control may retain DOM focus until after the render flush. */
	function hasLiveFocus(): boolean {
		const active = document.activeElement;
		return active instanceof HTMLElement && active !== document.body &&
			active.isConnected && !active.matches(':disabled') && active.getAttribute('aria-disabled') !== 'true';
	}

	function focusVisible(target: HTMLElement | null): void {
		target?.focus({ preventScroll: true });
		target?.scrollIntoView({ block: 'nearest', behavior: 'instant' });
	}

	function recoverConfirmFocus(): void {
		if (hasLiveFocus()) return;
		if (trackCount === 0) focusEmptyTarget();
		else focusVisible(currentRowElement() ?? revealCurrentButtonEl);
	}

	async function dismissConfirm(): Promise<void> {
		const heldFocus = confirmEl?.contains(document.activeElement) ?? false;
		pending = null;
		pendingTrigger = null;
		pendingAction = undefined;
		await tick();
		if (heldFocus) recoverConfirmFocus();
	}

	$effect.pre(() => {
		if (pending !== null && !pendingValid) void dismissConfirm();
	});

	async function openConfirm(kind: 'clear' | 'trim', event: Event): Promise<void> {
		const button = event.currentTarget;
		pendingTrigger = button instanceof HTMLButtonElement ? button : null;
		cancelNote = '';
		pendingAction = kind === 'clear' ? onclear : onclearupcoming;
		pendingGeneration = confirmGeneration;
		pending = kind;
		await tick();
		if (pending === kind && pendingValid) focusVisible(cancelButtonEl);
	}

	function requestClear(event: Event): void {
		if (!confirmDestructive) {
			void reportClear(event);
			return;
		}
		if (trackCount === 0) return;
		void openConfirm('clear', event);
	}

	function requestTrim(event: Event): void {
		if (!confirmDestructive) {
			void reportTrim(event, onclearupcoming);
			return;
		}
		if (upcoming <= 0) return;
		void openConfirm('trim', event);
	}

	async function cancelConfirm(): Promise<void> {
		const trigger = pendingTrigger;
		const kind = pending;
		if (kind === null) return;
		pending = null;
		pendingTrigger = null;
		pendingAction = undefined;
		cancelNote = kind === 'trim' ? 'Clear upcoming cancelled. Queue kept.' : 'Clear queue cancelled. Queue kept.';
		cancelNoteVersion += 1;
		await tick();
		focusVisible(trigger);
	}

	async function acceptConfirm(event: Event): Promise<void> {
		if (!(event.currentTarget instanceof HTMLButtonElement) || !event.currentTarget.isConnected) return;
		if (pending === null || !pendingValid) return;
		const action = pendingAction;
		pending = null;
		pendingTrigger = null;
		pendingAction = undefined;
		cancelNote = '';
		action?.();
		await tick();
		recoverConfirmFocus();
	}

	let normalizedQuery = $derived(filterQuery.trim().toLowerCase());

	function displayTitle(track: Track): string {
		return track.title?.trim() ? track.title : track.id;
	}

	function matchesQuery(track: Track, normalized: string): boolean {
		return matchesQueueQuery(track, normalized);
	}

	let visibleEntries = $derived.by(() => {
		const copies = new Map<string, number>();
		return queue.tracks
			.map((track, index) => {
				// A song queued twice gets a key per copy.
				const copy = copies.get(track.id) ?? 0;
				copies.set(track.id, copy + 1);
				return { track, index, key: copy ? `${track.id}#${copy}` : track.id };
			})
			.filter(({ track }) => matchesQuery(track, normalizedQuery));
	});
	const shown = $derived(panel ? visibleEntries.filter(({ index }) => index >= Math.max(selectedIndex, 0)) : visibleEntries);
	async function revealCurrent(): Promise<void> {
		if (selectedIndex < 0) return;
		if (!visibleEntries.some((entry) => entry.index === selectedIndex)) {
			filterQuery = '';
			await tick();
		}
		const row = currentRowElement();
		if (!row) return;
		row.focus({ preventScroll: true });
		row.scrollIntoView({ block: 'nearest', behavior: 'instant' });
	}

	async function reportTrim(event: Event, notify: (() => void) | undefined): Promise<void> {
		const button = event.currentTarget;
		notify?.();
		await tick();
		if (button instanceof HTMLButtonElement && button.disabled) {
			currentRowElement()?.focus({ preventScroll: true });
		}
	}

	let trackMenu = $state<MenuRequest | null>(null);
	export function dismissTrackMenu(): HTMLElement | undefined {
		const invoker = trackMenu?.invoker;
		trackMenu = null;
		return invoker;
	}
	let dropRow = $state<string | null>(null);
	let dropAfter = $state(false);
	let batchIds = $state<string[]>([]);
	const orderedBatch = $derived(queue.tracks.filter((track) => batchIds.includes(track.id)).map((track) => track.id));
	let batchAnchor = $state<string | null>(null);
	let moveBefore = $state('');
	$effect(() => {
		if (moveBefore && (batchIds.includes(moveBefore) || !queue.tracks.some((track) => track.id === moveBefore))) {
			moveBefore = '';
		}
	});
	let selectionGeneration: number | undefined;

	$effect(() => {
		const ids = queue.tracks.map((track) => track.id);
		if (selectionGeneration !== confirmGeneration) {
			selectionGeneration = confirmGeneration;
			batchIds = [];
			batchAnchor = null;
		} else {
			batchIds = pruneSelection(batchIds, ids);
			if (batchAnchor && !ids.includes(batchAnchor)) batchAnchor = null;
		}
	});

	async function clearBatch(event: Event): Promise<void> {
		const button = event.currentTarget;
		const heldFocus = button instanceof HTMLElement && document.activeElement === button;
		const returnId = visibleEntries.find(({ track }) => batchIds.includes(track.id))?.track.id;
		batchIds = [];
		batchAnchor = null;
		await tick();
		if (!focusStranded(heldFocus, button)) return;
		const row = [...(list?.querySelectorAll<HTMLElement>('[data-testid="queue-item"]') ?? [])]
			.find((row) => row.dataset.trackId === returnId);
		const target = row?.querySelector<HTMLInputElement>('input[type="checkbox"]');
		if (target) target.focus({ preventScroll: true });
		else if (currentRowElement()) currentRowElement()?.focus({ preventScroll: true });
		else if (queue.tracks.length) focusFilterEmptyTarget();
		else focusEmptyTarget();
	}

	function batchFor(id: string): string[] {
		return batchIds.includes(id) ? orderedBatch : [id];
	}

	function toggleBatch(id: string, range = false): void {
		batchIds = range
			? selectRange(batchIds, visibleEntries.map(({ track }) => track.id), batchAnchor, id)
			: toggleSelected(batchIds, id);
		batchAnchor = id;
	}

	function rowClick(event: MouseEvent, id: string): void {
		if (!onreorder || (!event.ctrlKey && !event.metaKey && !event.shiftKey)) return;
		if (event.target instanceof Element && event.target.closest('input, .queue-grip, .nt-track-like')) return;
		event.preventDefault();
		event.stopPropagation();
		toggleBatch(id, event.shiftKey);
	}

	function listKey(event: KeyboardEvent): void {
		if (!onreorder || !(event.target instanceof Element)) return;
		if (event.target.closest('input:not([type="checkbox"]), select, textarea, [contenteditable="true"]')) return;
		if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'a') {
			event.preventDefault();
			event.stopPropagation();
			batchIds = selectAllDisplayed(batchIds, visibleEntries.map(({ track }) => track.id));
		} else if (event.key === ' ' && batchIds.length && event.target.matches('[data-testid="queue-item"]')) {
			event.preventDefault();
			event.stopPropagation();
			const id = (event.target as HTMLElement).dataset.trackId;
			if (id) toggleBatch(id, event.shiftKey);
		}
	}

	async function removeBatch(ids: readonly string[]): Promise<void> {
		const beforeIds = visibleEntries.map(({ track }) => track.id);
		onremoveids?.(ids);
		await tick();
		if (document.activeElement !== document.body && document.activeElement?.isConnected) return;
		const survivor = survivorId(beforeIds, ids[0], new Set(queue.tracks.map((track) => track.id)));
		if (survivor && focusRemoveFor(survivor)) return;
		if (queue.tracks.length && focusFilterEmptyTarget()) return;
		focusEmptyTarget();
	}

	$effect(() => {
		void queue;
		void confirmGeneration;
		void interactionsUnavailable;
		void filterQuery;
		trackMenu = null;
		dropRow = null;
	});

	function toggleFavorites(ids: readonly string[], remove: boolean): void {
		const live = ids.filter((id) => queue.tracks.some((track) => track.id === id));
		if (live.length === 0) return;
		if (onfavoriteids) onfavoriteids(live, remove);
		else for (const id of live) if (favoriteIds.has(id) === remove) ontogglefavorite?.(id);
	}

	function focusMenuSurvivor(beforeIds: string[], removedId: string | undefined): void {
		const survivor = survivorId(beforeIds, removedId, new Set(visibleEntries.map(({ track }) => track.id)));
		if (survivor && focusRowControl(survivor, '[data-testid="queue-more"]')) return;
		if (menuHeading?.isConnected) menuHeading.focus({ preventScroll: true });
		else onmenufocusfallback?.();
	}

	function recoverMenuRemoval(beforeIds: string[], removedId: string | undefined): void {
		void tick().then(() => {
			if (document.activeElement !== document.body && document.activeElement?.isConnected) return;
			focusMenuSurvivor(beforeIds, removedId);
		});
	}

	async function runMenuReorder(invoker: HTMLElement, reorder: () => void): Promise<void> {
		// ContextMenu restores its invoker before running the action. Moving
		// the keyed row can detach that focused control during the render.
		const heldFocus = document.activeElement === invoker;
		const generation = confirmGeneration;
		reorder();
		await tick();
		if (generation !== confirmGeneration || interactionsUnavailable || !invoker.isConnected ||
			invoker.matches(':disabled, [aria-disabled="true"]') || !focusStranded(heldFocus, invoker)) return;
		focusVisible(invoker);
	}

	function openTrackMenu(id: string, invoker: HTMLElement, point?: { x: number; y: number }, focusMove = false): void {
		if (interactionsUnavailable || (!oninsert && !onreorder)) return;
		const index = queue.tracks.findIndex((track) => track.id === id);
		if (index < 0) return;
		const at = () => queue.tracks.findIndex((track) => track.id === id);
		const move = (to: number) => { const from = at(); if (from >= 0) onmove?.(from, to); };
		const actions: MenuAction[] = [];
		const ids = batchFor(id);
		const target = invoker.matches('li') ? invoker.querySelector<HTMLElement>('[data-testid="queue-more"]') ?? invoker : invoker;
		const reorderAction = (label: string, reorder: () => void): MenuAction => ({
			label,
			run: () => void runMenuReorder(target, reorder)
		});
		let request: MenuRequest;
		if (ids.length > 1 && onreorder) {
			const all = queue.tracks.map((track) => track.id);
			const atTop = all.slice(0, ids.length).every((x) => ids.includes(x));
			const atBottom = all.slice(all.length - ids.length).every((x) => ids.includes(x));
			if (onplaynextids) actions.push(reorderAction('Play next', () => onplaynextids?.(ids)));
			if (!atTop) actions.push(reorderAction('Move to top', () => onreorder?.(ids, queue.tracks.find((track) => !ids.includes(track.id))?.id ?? null)));
			if (!atBottom) actions.push(reorderAction('Move to bottom', () => onreorder?.(ids, null)));
			if (onfavoriteids || ontogglefavorite) {
				const starred = ids.every((x) => favoriteIds.has(x));
				actions.push({ label: starred ? 'Unstar all' : 'Star all', run: () => toggleFavorites(ids, starred) });
			}
			const songs = recordingIds(ids.map((x) => queue.tracks.find((track) => track.id === x)));
			if (songs.length) actions.push(addToPlaylistAction(songs));
			if (onremoveids) actions.push({ label: 'Remove from queue', destructive: true, run: () => {
				const beforeIds = visibleEntries.map(({ track }) => track.id);
				onremoveids?.(ids);
				recoverMenuRemoval(beforeIds, ids[0]);
			} });
			request = { ...menuAt(target, `${ids.length} selected tracks`, actions), ...point };
		} else {
			const last = queue.tracks.length - 1;
			if (onplaynow) actions.push({ label: 'Play now', run: () => { if (at() >= 0) onplaynow?.(at()); } });
			if (onplaynext) actions.push(reorderAction('Play next', () => { const i = at(); if (i >= 0) onplaynext?.(i); }));
			if (onmove && index > 0) {
				actions.push(reorderAction('Move to top', () => move(0)));
				actions.push(reorderAction('Move up', () => move(at() - 1)));
			}
			if (onmove && index < last) {
				actions.push(reorderAction('Move down', () => move(at() + 1)));
				actions.push(reorderAction('Move to bottom', () => move(queue.tracks.length - 1)));
			}
			if (onfavoriteids || ontogglefavorite) {
				const starred = favoriteIds.has(id);
				actions.push({ label: starred ? 'Unstar' : 'Star', run: () => toggleFavorites([id], starred) });
			}
			actions.push(...(rowActions?.(queue.tracks[index]!) ?? []));
			const songs = recordingIds([queue.tracks[index]]);
			if (songs.length) actions.push(addToPlaylistAction(songs));
			if (oncopylink) actions.push({ label: 'Copy link', atOnce: true, run: () => { if (at() >= 0) oncopylink?.(id); } });
			if (onremove) actions.push({ label: 'Remove from queue', destructive: true, run: () => {
				const i = at();
				if (i < 0) return;
				const beforeIds = visibleEntries.map((entry) => entry.track.id);
				onremove?.(i);
				recoverMenuRemoval(beforeIds, id);
			} });
			request = { ...menuAt(target, `Actions for ${displayTitle(queue.tracks[index]!)}`, actions), ...point };
		}
		if (focusMove) request.initialIndex = actions.findIndex((action) => action.label.startsWith('Move'));
		const beforeIds = visibleEntries.map(({ track }) => track.id);
		request.fallbackFocus = () => focusMenuSurvivor(beforeIds, id);
		trackMenu = request;
	}

	// Touch/pen drag release on the grip can still synthesize a click; it must not open the menu.
	let gripDragged = false;
	let gripOrigin = { x: 0, y: 0 };
	function gripDown(event: PointerEvent): void {
		gripDragged = false;
		gripOrigin = { x: event.clientX, y: event.clientY };
	}
	function gripMove(event: PointerEvent): void {
		if (event.pointerType !== 'mouse' && Math.hypot(event.clientX - gripOrigin.x, event.clientY - gripOrigin.y) >= 6) gripDragged = true;
	}
	function gripClick(event: MouseEvent, id: string): void {
		event.stopPropagation();
		if (gripDragged && event.detail !== 0) { gripDragged = false; event.preventDefault(); return; }
		gripDragged = false;
		openTrackMenu(id, event.currentTarget as HTMLElement, undefined, true);
	}

	function dropDestination(event: Pick<DragEvent, 'target' | 'clientY'>, moving: readonly string[] = []): string | null {
		const row = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-testid="queue-item"]') : null;
		const id = row?.dataset.trackId;
		const index = queue.tracks.findIndex((track) => track.id === id);
		if (!row || index < 0) { dropRow = null; return null; }
		dropRow = id ?? null;
		dropAfter = event.clientY > row.getBoundingClientRect().top + row.getBoundingClientRect().height / 2;
		return queue.tracks.slice(index + (dropAfter ? 1 : 0))
			.find((track) => !moving.includes(track.id))?.id ?? null;
	}

	function acceptsDrop(event: DragEvent): boolean {
		const drag = activeTrackDrag(event);
		return !interactionsUnavailable && !!drag && (drag.queue === list ? !!onreorder : drag.queue === null && !!oninsert);
	}

	function dragover(event: DragEvent): void {
		if (!acceptsDrop(event)) return;
		event.preventDefault();
		if (event.dataTransfer) event.dataTransfer.dropEffect = activeTrackDrag(event)?.queue ? 'move' : 'copy';
		dropDestination(event);
	}

	function drop(event: DragEvent): void {
		if (!acceptsDrop(event)) return;
		const drag = droppedTrackDrag(event);
		if (!drag) return;
		event.preventDefault();
		const beforeId = dropDestination(event, drag.ids);
		if (drag.queue === list) onreorder?.(drag.ids, beforeId);
		else oninsert?.(drag.ids, beforeId);
		dropRow = null;
		endTrackDrag();
	}

	function reportSelect(event: Event, index: number, trackId: string): void {
		const button = event.currentTarget;
		if (!(button instanceof HTMLButtonElement)) return;
		if (!button.isConnected) return;
		if (!onselect) return;
		if (queue.tracks[index]?.id !== trackId) return;
		if (!Number.isInteger(index) || index < 0 || index >= queue.tracks.length) return;
		onselect(index);
	}
</script>

{#if oninsert || onreorder}
	<h2 tabindex="-1" data-queue-heading bind:this={menuHeading}>Queue</h2>
{/if}
<p class:nt-visually-hidden={panel} data-testid="now-playing" role={liveRegions ? 'status' : undefined}>
	{#if current}
		<!-- String expression: Svelte trims the leading space of ` — ` after
			{#if}, rendering an asymmetric `Title— Artist`. -->
		Now playing: {displayTitle(current)}{#if current.artist}{' — '}{current.artist}{/if}
	{:else}
		Queue is empty
	{/if}
</p>

<p class:nt-visually-hidden={panel} data-testid="queue-position">
	{#if trackCount === 0}
		Queue selection: Queue is empty
	{:else if selectedIndex < 0}
		Queue selection: No track selected, {trackCount}
		{trackCount === 1 ? 'track' : 'tracks'}
	{:else}
		Queue selection: Track {selectedIndex + 1} of {trackCount}, {upcoming} upcoming
	{/if}
</p>

<p class:nt-visually-hidden={panel} data-testid="queue-announcement" role={liveRegions ? 'status' : undefined}>{#key announcementVersion}{announcement}{/key}</p>

{#if !panel}
<button
	type="button"
	data-testid="player-next"
	disabled={!current}
	onclick={() => onnext?.()}
>
	Next
</button>

<button
	type="button"
	data-testid="queue-reveal-current"
	bind:this={revealCurrentButtonEl}
	disabled={selectedIndex < 0}
	onclick={revealCurrent}
>
	Show current track
</button>

<ShuffleUpcoming state={queue} {onshuffle} {radioActive} {liveRegions} />

<QueueFilter bind:filterQuery />

<p data-testid="queue-filter-count" role={liveRegions ? 'status' : undefined}>
	{visibleEntries.length} of {trackCount} tracks
</p>
{/if}

{#if trackCount > 0 && visibleEntries.length === 0}
	<p data-testid="queue-filter-empty" tabindex="-1" bind:this={filterEmptyTarget}>No matches in this queue</p>
{/if}

{#if onreorder && batchIds.length > 0}
	<div class="queue-selection" data-testid="queue-selection-toolbar" aria-label="Selected queue tracks">
		<p role={liveRegions ? 'status' : undefined}>{batchIds.length} selected in queue</p>
		{#if onplaynextids}<button type="button" onclick={() => onplaynextids?.(orderedBatch)}>Play next</button>{/if}
		<label>Move selected before
			<select bind:value={moveBefore}>
				<option value="">End of queue</option>
				{#each queue.tracks.filter((track) => !batchIds.includes(track.id)) as track (track.id)}
					<option value={track.id}>{displayTitle(track)}</option>
				{/each}
			</select>
		</label>
		<button type="button" onclick={() => onreorder?.(orderedBatch, moveBefore || null)}>Move selected</button>
		{#if onremoveids}<button type="button" onclick={() => void removeBatch(batchIds)}>Remove selected from queue</button>{/if}
		<button type="button" onclick={clearBatch}>Done</button>
	</div>
{/if}

{#if panel && trackCount > 0}{@render clearQueue()}{/if}
<!-- svelte-ignore a11y_no_noninteractive_element_interactions: list-scoped selection shortcuts preserve native input handling. -->
<ol class:panel aria-label="Playback queue" bind:this={list}
	data-testid="queue-drop-target"
	data-accepts-tracks={oninsert ? '' : undefined}
	onkeydown={listKey}
	ondragover={dragover} ondrop={drop}
	ondragleave={(event) => { if (!(event.relatedTarget instanceof Node) || !list?.contains(event.relatedTarget)) dropRow = null; }}
>
	{#each shown as { track, index, key } (key)}
		{#if panel && (index === selectedIndex || index === selectedIndex + 1)}
			<li class="queue-label">{index === selectedIndex ? 'Now playing' : 'Next up'}</li>
		{/if}
		<!-- svelte-ignore a11y_no_noninteractive_tabindex a11y_no_noninteractive_element_interactions: rows are programmatic targets, not tab stops; modifier-click selects without activating controls. -->
		<li
			class="queue-row"
			class:drop-before={dropRow === track.id && !dropAfter}
			class:drop-after={dropRow === track.id && dropAfter}
			use:contextMenu={!interactionsUnavailable && (oninsert || onreorder) ? (invoker, point) => openTrackMenu(track.id, invoker, point) : undefined}
			data-testid="queue-item"
			data-track-id={track.id}
			data-selected={batchIds.includes(track.id) ? '' : undefined}
			onclickcapture={(event) => rowClick(event, track.id)}
			aria-current={index === selectedIndex ? 'true' : undefined}
			tabindex={index === selectedIndex ? -1 : undefined}
		>
			{#if onreorder}
				<label class="queue-batch-select">
					<input type="checkbox" aria-label="Select {displayTitle(track)} for queue actions"
						checked={batchIds.includes(track.id)}
						onclick={(event) => { event.stopPropagation(); toggleBatch(track.id, event.shiftKey); event.currentTarget.checked = batchIds.includes(track.id); }}
						onkeydown={(event) => { if (event.key === ' ' && event.shiftKey) { event.preventDefault(); toggleBatch(track.id, true); } }} />
				</label>
			{/if}
			{#if onreorder}
				<button type="button" class="queue-grip" draggable="true"
					use:pointerQueueDrag={{
						ids: () => interactionsUnavailable ? [] : batchFor(track.id), list: () => list, version: dragVersion,
						hover: (target, clientY) => { dropDestination({ target, clientY }); },
						drop: (ids, target, clientY) => { onreorder?.(ids, dropDestination({ target, clientY }, ids)); dropRow = null; },
						cancel: () => { dropRow = null; }
					}}
					aria-label="Reorder {displayTitle(track)}" aria-haspopup="menu"
					onpointerdown={gripDown} onpointermove={gripMove}
					onclick={(event) => gripClick(event, track.id)}
					ondragstart={(event) => startTrackDrag(event, interactionsUnavailable ? [] : batchFor(track.id), list)}
				>Reorder</button>
			{/if}
			{#if panel}
				<button type="button" class="queue-play" aria-label="Play {displayTitle(track)}{track.artist ? ' — ' + track.artist : ''}" onclick={() => onplaynow?.(index)}>
					<span class="queue-art" aria-hidden="true"><Artwork src={track.artworkUrl} /></span>
					<span class="queue-text">
						<strong>{displayTitle(track)}</strong>
						{#if track.artist}<small>{track.artist}</small>{/if}
						{#if track.suggestion}<small class="suggested">{track.suggestion === 'autoplay' ? 'Autoplay' : 'Added by Smart Shuffle'}</small>{/if}
					</span>
					{#if index === selectedIndex}<span class="queue-marker" aria-hidden="true"><i></i><i></i><i></i></span>{/if}
				</button>
				{#if track.durationMs}<span class="queue-time">{formatDuration(track.durationMs / 1000)}</span>{/if}
			{:else}
				{displayTitle(track)}{#if track.artist}{' — '}{track.artist}{/if}
			{/if}
			{#if oninsert || onreorder}
				<button type="button" class="queue-more" data-testid="queue-more" aria-haspopup="menu"
					aria-label="More actions for {displayTitle(track)}" aria-disabled={interactionsUnavailable}
					onclick={(event) => openTrackMenu(track.id, event.currentTarget)}
				><svg aria-hidden="true" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="1" /><circle cx="19" cy="12" r="1" /><circle cx="5" cy="12" r="1" /></svg></button>
			{/if}
			{#if likeControls}
				{@const control = interactionsUnavailable ? undefined : likeControls(track.id)}
				{#if control}<TrackLikeButton title={displayTitle(track)} {control} />{/if}
			{/if}
			{#if ontogglefavorite}
				<button
					type="button"
					class="queue-star"
					aria-label="{favoriteIds.has(track.id) ? 'Unstar' : 'Star'} {displayTitle(track)}"
					aria-pressed={favoriteIds.has(track.id)}
					onclick={() => ontogglefavorite?.(track.id)}
				>
					<span aria-hidden="true">{favoriteIds.has(track.id) ? '★' : '☆'}</span>
				</button>
			{/if}
			{#if oncopylink}
				<button
					type="button"
					class="queue-copy-link"
					data-testid="queue-copy-link"
					aria-label="Copy link {displayTitle(track)}"
					onclick={() => oncopylink?.(track.id)}
				>
					Copy link
				</button>
			{/if}
			<button
				type="button"
				data-queue-step
				aria-label="Move {displayTitle(track)} up"
				disabled={index === 0}
				onclick={(event) => reportMove(event.currentTarget, index, index - 1)}
			>
				{#if panel}<span class="queue-up"><Icon name="chevron-down" size={16} /></span>{:else}Up{/if}
			</button>
			<button
				type="button"
				data-queue-step
				aria-label="Move {displayTitle(track)} down"
				disabled={index === trackCount - 1}
				onclick={(event) => reportMove(event.currentTarget, index, index + 1)}
			>
				{#if panel}<Icon name="chevron-down" size={16} />{:else}Down{/if}
			</button>
			{#if trackCount > 1 && !panel}
				<button
					type="button"
					aria-label="Move {displayTitle(track)} to top"
					disabled={index === 0}
					onclick={(event) => reportMove(event.currentTarget, index, 0)}
				>
					Top
				</button>
				<button
					type="button"
					aria-label="Move {displayTitle(track)} to bottom"
					disabled={index === trackCount - 1}
					onclick={(event) => reportMove(event.currentTarget, index, trackCount - 1)}
				>
					Bottom
				</button>
			{/if}
			{#if !panel}
				<button
					type="button"
					aria-label="Play {displayTitle(track)} next"
					onclick={() => onplaynext?.(index)}
				>
					Next
				</button>
			{/if}
			<button
				type="button"
				aria-label="Remove {displayTitle(track)} from queue"
				onclick={(event) => void reportRemove(event, index)}
			>
				{#if panel}<Icon name="x" size={16} />{:else}Remove{/if}
			</button>
			{#if onselect}
				<button
					type="button"
					aria-label="Select {displayTitle(track)}"
					onclick={(event) => reportSelect(event, index, track.id)}
				>
					Select
				</button>
			{/if}
		</li>
	{/each}
</ol>

{#if onkeepcurrentandupcoming}
	<button
		type="button"
		disabled={selectedIndex <= 0}
		onclick={(event) => void reportTrim(event, onkeepcurrentandupcoming)}
	>
		Keep current and upcoming
	</button>
{/if}
{#if onclearupcoming}
	<button
		type="button"
		disabled={selectedIndex < 0 || selectedIndex >= trackCount - 1}
		onclick={requestTrim}
	>
		Clear upcoming
	</button>
{/if}

{#if trackCount === 0}
	{#if panel}
		<div class="queue-empty">
			<h3 data-testid="queue-empty-focus" tabindex="-1" bind:this={emptyTarget}>Queue is empty</h3>
			<p>Songs you play or queue line up here.</p>
			<a class="nt-button" href="/search">Find music</a>
		</div>
	{:else}
		<p data-testid="queue-empty-focus" tabindex="-1" bind:this={emptyTarget}>Queue is empty</p>
	{/if}
{/if}

{#if !panel}{@render clearQueue()}{/if}

{#if pending !== null && pendingValid}
	<fieldset class="queue-confirm" data-testid="queue-clear-confirm" bind:this={confirmEl}>
		<legend>{pending === 'clear' ? 'Clear queue?' : 'Clear upcoming?'}</legend>
		<p id="{confirmId}-message" aria-live="polite" aria-atomic="true">
			{#if pending === 'clear'}
				Remove all {trackCount} {trackCount === 1 ? 'track' : 'tracks'} from the queue? This cannot be undone.
			{:else}
				Remove {upcoming} upcoming {upcoming === 1 ? 'track' : 'tracks'} from the queue? The current track stays. This cannot be undone.
			{/if}
		</p>
		<div class="queue-confirm-actions">
			<button
				type="button"
				bind:this={cancelButtonEl}
				aria-describedby="{confirmId}-message"
				onclick={() => void cancelConfirm()}
			>
				Cancel
			</button>
			<button type="button" aria-describedby="{confirmId}-message" onclick={(event) => void acceptConfirm(event)}>
				{pending === 'clear' ? 'Yes, clear queue' : 'Yes, clear upcoming'}
			</button>
		</div>
	</fieldset>
{/if}

<p data-testid="queue-confirm-feedback" aria-live={liveRegions ? 'polite' : undefined}>{#key cancelNoteVersion}{cancelNote}{/key}</p>

{#snippet clearQueue()}
	<button
		type="button"
		class:queue-clear={panel}
		disabled={queue.tracks.length === 0}
		onclick={requestClear}
	>
		Clear queue
	</button>
{/snippet}

{#if trackMenu}
	{#key trackMenu}
		<ContextMenu request={trackMenu} onclose={() => (trackMenu = null)} />
	{/key}
{/if}

<style>
	ol.panel { margin: 0; padding: 0; list-style: none; }
	.panel .queue-label { margin-block: var(--nt-space-4) var(--nt-space-px-4); padding-inline: var(--nt-space-px-16); font-size: var(--nt-text-lg); font-weight: var(--nt-weight-display); }
	.panel .queue-row { clear: inline-end; display: grid; grid-template-columns: minmax(0, 1fr) auto auto auto auto; align-items: center; padding-inline-end: var(--nt-space-px-8); border-radius: var(--nt-radius-sm); }
	.panel .queue-row:is(:hover, :focus-within) { background: var(--nt-shell-hover); }
	.panel .queue-row > button { border: 0; background: none; color: var(--nt-fg-muted); font: inherit; cursor: pointer; }
	.panel .queue-row > button:is(:hover, :focus-visible) { color: var(--nt-fg); }
	.panel .queue-row > .queue-play { display: grid; grid-template-columns: 2.5rem minmax(0, 1fr) auto; align-items: center; gap: var(--nt-space-px-12); min-height: 3.5rem; padding: var(--nt-space-px-8) var(--nt-space-px-16); color: var(--nt-fg); text-align: start; }
	.queue-art :global(img) { display: block; inline-size: 100%; aspect-ratio: 1; object-fit: cover; border-radius: var(--nt-radius-sm); }
	.queue-text { display: grid; min-inline-size: 0; }
	.queue-text :is(strong, small) { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.queue-text small, .queue-time { color: var(--nt-fg-muted); }
	.queue-text small.suggested { color: var(--nt-accent); }
	.panel [aria-current='true'] .queue-text strong { color: var(--nt-accent); }
	.queue-marker { display: inline-flex; align-items: end; gap: 2px; block-size: 1rem; color: var(--nt-accent); }
	.queue-marker i { inline-size: 3px; background: currentColor; border-radius: 1px; block-size: 60%; }
	.queue-marker i:nth-child(2) { block-size: 100%; }
	.queue-time { padding-inline: var(--nt-space-2); font-variant-numeric: tabular-nums; }
	.panel .queue-row > button:not(.queue-play) { display: inline-grid; place-items: center; inline-size: 0; min-block-size: 2rem; padding: 0; overflow: hidden; border-radius: 50%; opacity: 0; }
	.panel .queue-row:is(:hover, :focus-within) > button:not(.queue-play) { inline-size: 2rem; opacity: 1; }
	.panel .queue-row > button:disabled { visibility: hidden; }
	.queue-up { display: inline-grid; transform: rotate(180deg); }
	@media (hover: none) { .panel .queue-row > button:not(.queue-play) { inline-size: 2rem; opacity: 1; } }
	.queue-clear { float: inline-end; margin-inline-start: var(--nt-space-3); padding: var(--nt-space-px-4) var(--nt-space-px-8); border: 0; background: none; color: var(--nt-fg-muted); font: inherit; font-weight: var(--nt-weight-strong); cursor: pointer; }
	.queue-clear:hover { color: var(--nt-fg); text-decoration: underline; }
	.queue-clear:disabled { display: none; }
	.queue-empty { display: grid; justify-items: center; gap: var(--nt-space-2); padding: var(--nt-space-5) var(--nt-space-3); text-align: center; }
	.queue-empty :is(h3, p) { margin: 0; }
	.queue-empty p { color: var(--nt-fg-muted); }
	ol { min-height: 48px; }
	.queue-grip { cursor: grab; min-height: 40px; touch-action: none; }
	.queue-more, .queue-batch-select { min-width: 40px; min-height: 40px; }
	.queue-more[aria-disabled='true'] { color: var(--nt-fg-muted); cursor: default; background: transparent; }
	.queue-batch-select { display: inline-flex; align-items: center; justify-content: center; }
	.queue-batch-select input { width: 1.5rem; height: 1.5rem; }
	.queue-row[data-selected] { background: var(--nt-bg-raised); outline: 1px solid var(--nt-accent); }
	.queue-selection { display: flex; flex-wrap: wrap; gap: var(--nt-space-2); align-items: center; }
	.queue-selection button, .queue-selection select { min-height: 40px; font: inherit; }
	@media (pointer: coarse) {
		.queue-grip, .queue-more, .queue-batch-select, .queue-selection button, .queue-selection select { min-width: 48px; min-height: 48px; }
		.queue-more, .queue-batch-select { min-width: 48px; }
	}
	:global(html[data-track-dragging='library']) ol[data-accepts-tracks] {
		outline: 2px dashed var(--nt-accent);
	}
	:global(html[data-track-dragging]) .drop-before { box-shadow: 0 -2px var(--nt-accent); }
	:global(html[data-track-dragging]) .drop-after { box-shadow: 0 2px var(--nt-accent); }

	.queue-star {
		min-width: 2.75rem;
		min-height: 2.75rem;
		font: inherit;
		color: inherit;
		cursor: pointer;
		vertical-align: middle;
	}

	.queue-copy-link {
		min-height: 2.75rem;
		font: inherit;
		cursor: pointer;
	}

	.queue-star:focus-visible,
	.queue-copy-link:focus-visible {
		outline: 2px solid var(--nt-accent, currentColor);
		outline-offset: 2px;
	}

	.queue-confirm {
		min-width: 0;
		margin-inline: 0;
		padding: var(--nt-space-2) var(--nt-space-3);
		color: var(--nt-fg);
		background: var(--nt-bg-raised);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius);
	}

	.queue-confirm p {
		overflow-wrap: anywhere;
	}

	.queue-confirm-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--nt-space-2) var(--nt-space-3);
	}

	.queue-confirm button {
		min-height: 2.75rem;
		padding: var(--nt-space-2) var(--nt-space-3);
		font: inherit;
	}

	.queue-confirm button:focus-visible {
		outline: 2px solid var(--nt-accent, currentColor);
		outline-offset: 2px;
	}

	.queue-row {
		overflow-wrap: anywhere;
		scroll-margin-block: 4px;
	}

	.queue-row:focus {
		outline: 2px solid var(--nt-accent, currentColor);
		outline-offset: 2px;
	}

	[data-testid='queue-empty-focus'],
	[data-testid='queue-filter-empty'] {
		scroll-margin-block: 4px;
	}

	[data-testid='queue-empty-focus']:focus,
	[data-testid='queue-filter-empty']:focus {
		outline: 2px solid var(--nt-accent, currentColor);
		outline-offset: 2px;
	}
</style>
