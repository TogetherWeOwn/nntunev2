<script lang="ts" generics="Row extends TrackRow = TrackRow">
	import { tick, untrack, type Snippet } from 'svelte';
	import { goto } from '$app/navigation';
	import Icon from '../design/Icon.svelte';
	import ContextMenu from '../interactions/ContextMenu.svelte';
	import { contextMenu, menuAt, type MenuAction, type MenuRequest } from '../interactions/context-menu.js';
	import { openCredits } from '../catalogue/openCredits.js';
	import { identifyQueued } from '../library/identify-queued.js';
	import { addToPlaylistAction } from '../library/playlist-menu.js';
	import { recordingIds, savedSongs } from '../library/playlist-rows.js';
	import { tasteExclusionActions } from '../library/taste-exclusion-menu.js';
	import { listener, ownerOfItem, type ListenerOwner } from '../listener/index.svelte.js';
	import Artwork from '../player/Artwork.svelte';
	import { holdOwner } from '../api/client.js';
	import { pushToast } from '../shell/toasts.js';
	import { hidden, hiddenMenuActions, showAgain } from '../settings/hidden.svelte.js';
	import { formatCount, formatCountShort } from '../format.js';
	import { tasteExclusions } from '../settings/taste-exclusions.svelte.js';
	import { formatTrackDuration } from '../trackRequests.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import type { PickedRow, TrackRow } from './track-table.js';

	type RowLike = { liked: boolean; pending: boolean; toggle: () => void | Promise<void> };

	let {
		rows, label, onplay, searchResults = false, playingKey, playingId = null, playing = false, highlightId = null, view = 'list', showArt = true, likes,
		onplaynext, onqueue, onradio, oncopylink, onshare, onmove, extraActions, request, dateLabel = 'Date added', listTestId, itemTestId
	}: {
		rows: readonly Row[]; label: string; onplay: (row: Row & PickedRow) => void;
		/** A public Search result can be chosen by the listener opening the menu. Playback still uses the row owner. */
		searchResults?: boolean;
		playingKey?: string | null; playingId?: string | null; playing?: boolean; highlightId?: string | null; view?: 'list' | 'compact'; showArt?: boolean;
		likes?: (row: Row) => RowLike | undefined;
		onplaynext?: (row: Row) => void; onqueue?: (row: Row) => void; onradio?: (row: Row) => void; oncopylink?: (row: Row) => void; onshare?: (row: Row) => void;
		onmove?: (from: number, to: number) => void;
		extraActions?: (row: NoInfer<Row>) => MenuAction[]; request?: Snippet<[NoInfer<Row>]>; dateLabel?: string;
		listTestId?: string; itemTestId?: string;
	} = $props();

	$effect(() => {
		void listener.revision;
		untrack(() => void tasteExclusions.load());
	});

	const hasAlbum = $derived(rows.some((row) => row.album));
	const hasDate = $derived(rows.some((row) => row.addedAt !== undefined));
	const hasPlays = $derived(rows.some((row) => row.plays !== undefined));
	let selectedKey = $state<string | null>(null);
	const tabKey = $derived(rows.some((row) => row.key === selectedKey) ? selectedKey : rows[0]?.key);
	let list = $state<HTMLOListElement>();
	let menu = $state.raw<MenuRequest | null>(null);
	let menuHeartRow = $state.raw<Row>();
	$effect(() => {
		if (menu && menuHeartRow && !likes?.(menuHeartRow)) menu = null;
	});
	let pointer = 'mouse';
	let scrolledFor: string | null = null;
	const player = (() => { try { return getAppPlayer(); } catch { return undefined; } })();

	$effect(() => {
		const target = highlightId && rows.some((row) => row.id === highlightId) ? highlightId : null;
		if (!target) return void (scrolledFor = null);
		if (scrolledFor === target) return;
		scrolledFor = target;
		const row = [...(list?.children ?? [])].find((item) => item.getAttribute('data-id') === target);
		row?.scrollIntoView({ block: 'center' });
	});

	const target = (row: TrackRow) => ({ recordingMbid: row.recordingMbid, artistMbid: row.artistMbid });
	function unhide(row: TrackRow) {
		const owner = ownerOfItem(row) ?? untrack(() => listener.current);
		if (!owner || !owner.ensureCurrent()) return;
		showAgain(target(row));
	}

	const addedOn = (seconds: number) => new Date(seconds * 1000).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });

	function forPlaylist(owner: ListenerOwner, actions: MenuAction[]): MenuAction[] {
		return actions.map((action) => action.children
			? { ...action, children: forPlaylist(owner, action.children) }
			: { ...action, run: async () => {
				if (!owner.ensureCurrent()) return;
				const sent = await holdOwner(owner.session, action.run);
				if (!sent && owner.ensureCurrent()) pushToast('We couldn’t add that song. Try again.');
			} });
	}

	function actionsFor(row: Row, owner: ListenerOwner | null): MenuAction[] {
		const heart = likes?.(row);
		const songs = recordingIds([row]);
		const add = songs.length ? [addToPlaylistAction(savedSongs([row]))] : [];
		return [
			...(onplaynext && row.playable ? [{ label: 'Play next', run: () => onplaynext(row) }] : []),
			...(onqueue && row.playable ? [{ label: 'Add to queue', run: () => onqueue(row) }] : []),
			...(onradio && row.playable && songs.length ? [{ label: 'Go to song radio', run: () => onradio(row) }] : []),
			...(row.artistHref ? [{ label: 'Go to artist', run: () => void goto(row.artistHref!) }] : []),
			...(row.albumHref ? [{ label: 'Go to album', run: () => void goto(row.albumHref!) }] : []),
			...(songs.length ? [{ label: 'Show credits', run: () => void openCredits(songs[0]!, owner?.session) }] : []),
			...(owner ? forPlaylist(owner, add) : add),
			...(heart ? [{ label: heart.liked ? 'Remove from Liked Songs' : 'Save to Liked Songs', disabled: heart.pending, run: () => void heart.toggle() }] : []),
			...tasteExclusionActions('track', row.id, owner?.session),
			...(onshare && !row.unlinkable ? [{ label: 'Share', run: () => onshare(row) }] : []),
			...hiddenMenuActions({ ...row, artist: row.credits?.[0]?.name ?? row.artist }, owner?.session)
				.map(({ label, run }) => ({ label, run: () => { run(); if (player) identifyQueued(player, rows); } })),
			...(oncopylink && !row.unlinkable ? [{ label: 'Copy link', atOnce: true, run: () => oncopylink(row) }] : []),
			...moveActions(row),
			...(extraActions?.(row) ?? [])
		];
	}

	function moveActions(row: Row): MenuAction[] {
		const index = rows.indexOf(row);
		if (!onmove || index < 0) return [];
		return [
			...(index > 0 ? [{ label: 'Move up', run: () => move(index, index - 1) }] : []),
			...(index < rows.length - 1 ? [{ label: 'Move down', run: () => move(index, index + 1) }] : [])
		];
	}

	let status = $state('');
	let dragFrom = $state<number | null>(null);
	let dropAt = $state<number | null>(null);
	let dragKeys: string[] = [];
	let pointerY = 0;
	let frame = 0;

	function move(from: number, to: number, focusGrip = false) {
		const row = rows[from];
		if (!onmove || !row || to === from || to < 0 || to >= rows.length) return;
		onmove(from, to);
		status = `Moved ${row.title} to position ${to + 1} of ${rows.length}`;
		if (focusGrip) void tick().then(() => list?.children[to]?.querySelector<HTMLElement>('.grip')?.focus());
	}

	function insertionAt(y: number) {
		const items = [...(list?.children ?? [])];
		const below = items.findIndex((item) => y < item.getBoundingClientRect().top + item.getBoundingClientRect().height / 2);
		return below < 0 ? items.length : below;
	}

	function scrollParent(node: HTMLElement | null) {
		for (let at = node?.parentElement; at; at = at.parentElement) if (/(auto|scroll)/.test(getComputedStyle(at).overflowY) && at.scrollHeight > at.clientHeight) return at;
		return document.scrollingElement;
	}

	function autoscroll() {
		const parent = scrollParent(list ?? null);
		if (parent && dragFrom !== null) {
			const box = parent === document.scrollingElement ? { top: 0, bottom: innerHeight } : parent.getBoundingClientRect();
			const edge = Math.min(64, (box.bottom - box.top) / 4);
			const speed = pointerY < box.top + edge ? -(box.top + edge - pointerY) : pointerY > box.bottom - edge ? pointerY - box.bottom + edge : 0;
			if (speed) {
				parent.scrollBy({ top: Math.max(-24, Math.min(24, speed / 2)), behavior: 'instant' });
				dropAt = insertionAt(pointerY);
			}
		}
		frame = dragFrom === null ? 0 : requestAnimationFrame(autoscroll);
	}

	function gripDown(event: PointerEvent, index: number) {
		if (!event.isPrimary || event.button !== 0 || dragFrom !== null) return;
		(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
		dragKeys = rows.map((row) => row.key);
		dragFrom = dropAt = index;
		pointerY = event.clientY;
		document.documentElement.dataset.rowDragging = '';
		frame = requestAnimationFrame(autoscroll);
	}

	function gripMove(event: PointerEvent) {
		if (dragFrom === null) return;
		pointerY = event.clientY;
		dropAt = insertionAt(event.clientY);
	}

	function gripEnd(commit: boolean) {
		const from = dragFrom, at = dropAt;
		dragKeys = [];
		dragFrom = dropAt = null;
		cancelAnimationFrame(frame);
		delete document.documentElement.dataset.rowDragging;
		if (commit && from !== null && at !== null) move(from, at > from ? at - 1 : at, true);
	}
	// A background refresh can keep the grip mounted while invalidating both drag indices.
	$effect(() => {
		if (dragFrom === null) return;
		if (!onmove || rows.length !== dragKeys.length || rows.some((row, i) => row.key !== dragKeys[i])) gripEnd(false);
	});

	// A grip that leaves the page gets no event, so a list that goes away mid-drag would keep scrolling the page.
	$effect(() => () => gripEnd(false));

	function gripKey(event: KeyboardEvent, index: number) {
		if (event.key === 'Escape' && dragFrom !== null) return gripEnd(false);
		if (!event.altKey || (event.key !== 'ArrowUp' && event.key !== 'ArrowDown')) return;
		event.preventDefault();
		move(index, index + (event.key === 'ArrowUp' ? -1 : 1), true);
	}

	function openMenu(row: Row, invoker: HTMLElement, point?: { x: number; y: number }) {
		// ContextMenu checks the opener across all submenus, including sign-ins that storage refused.
		const owner = searchResults ? null : ownerOfItem(row) ?? untrack(() => listener.current);
		if (owner && !owner.ensureCurrent()) return;
		const anchor = invoker.matches('li') ? invoker.querySelector<HTMLElement>('.more') ?? invoker : invoker;
		menuHeartRow = likes?.(row) ? row : undefined;
		menu = { ...menuAt(anchor, `Actions for ${row.title}`, actionsFor(row, owner)), owner, ...point };
	}

	const pick = (row: Row) => onplay(row as Row & PickedRow);

	function rowClick(event: MouseEvent, row: Row) {
		if ((event.target as Element).closest('a, button')) return;
		selectedKey = row.key;
		if (pointer !== 'mouse' && row.playable) pick(row);
	}

	function rowKey(event: KeyboardEvent, row: Row) {
		if (event.target !== event.currentTarget) return;
		if (event.key === 'Enter' && row.playable) {
			event.preventDefault();
			pick(row);
		} else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
			event.preventDefault();
			let sibling = event.currentTarget as Element | null;
			do sibling = event.key === 'ArrowDown' ? sibling!.nextElementSibling : sibling!.previousElementSibling;
			while (sibling && !sibling.matches('.row'));
			(sibling as HTMLElement | null)?.focus();
		}
	}
</script>

<div class="wrap">
<div class="songs" class:compact={view === 'compact'} class:asks={request && rows.some((row) => !row.playable)} class:album={hasAlbum} class:date={hasDate} class:counted={hasPlays} class:reorder={!!onmove}>
	<div class="head" aria-hidden="true">
		<span class="index">#</span><span>Title</span>
		{#if hasAlbum}<span class="album-cell">Album</span>{/if}
		{#if hasDate}<span class="date-cell">{dateLabel}</span>{/if}
		{#if hasPlays}<span class="plays-cell">Plays</span>{/if}
		<span></span><span class="duration"><Icon name="clock" size={16} /></span><span></span>
	</div>
	<ol bind:this={list} aria-label={label} data-testid={listTestId}>
		{#each rows as row, index (row.key)}
			{@const current = row.playable && (playingKey === undefined ? row.id === playingId : row.key === playingKey)}
			{@const heart = likes?.(row)}
			{@const hid = hidden.isBlocked(target(row))}
			{#if row.group && row.group !== rows[index - 1]?.group}
				<li class="group"><Icon name="disc-3" size={16} />{row.group}</li>
			{/if}
			<!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -- the row repeats what its Play button and Enter do; every control inside stays a real button or link -->
			<li class="row" class:current class:hid class:dim={!row.playable} class:selected={selectedKey === row.key} class:request={!row.playable && request}
				class:dragging={dragFrom === index} class:drop-before={dragFrom !== null && dropAt === index && dropAt !== dragFrom && dropAt !== dragFrom + 1}
				class:drop-after={dragFrom !== null && dropAt === rows.length && index === rows.length - 1 && dropAt !== dragFrom + 1}
				class:highlighted={row.id === highlightId} data-highlighted={row.id === highlightId ? '' : undefined} data-id={row.id} data-testid={itemTestId}
				aria-current={current ? 'true' : undefined} tabindex={row.key === tabKey ? 0 : -1}
				onfocus={() => (selectedKey = row.key)}
				use:contextMenu={(invoker, point) => openMenu(row, invoker, point)}
				onpointerdown={(event) => (pointer = event.pointerType)}
				onclick={(event) => rowClick(event, row)}
				ondblclick={(event) => { if (row.playable && !(event.target as Element).closest('a, button')) pick(row); }}
				onkeydown={(event) => rowKey(event, row)}>
				{#if onmove}
					<button type="button" class="grip" aria-label={`Reorder ${row.title}`} aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown" title="Drag to reorder, or press Alt and an arrow key"
						onpointerdown={(event) => gripDown(event, index)} onpointermove={gripMove}
						onpointerup={() => gripEnd(true)} onpointercancel={() => gripEnd(false)} onlostpointercapture={() => gripEnd(false)}
						onkeydown={(event) => gripKey(event, index)}><svg viewBox="0 0 16 16" width="16" height="16" fill="currentColor" aria-hidden="true"><circle cx="5.5" cy="3.5" r="1.4"/><circle cx="10.5" cy="3.5" r="1.4"/><circle cx="5.5" cy="8" r="1.4"/><circle cx="10.5" cy="8" r="1.4"/><circle cx="5.5" cy="12.5" r="1.4"/><circle cx="10.5" cy="12.5" r="1.4"/></svg></button>
				{/if}
				<span class="index">
					{#if row.playable}
						<button type="button" class="start" aria-label={`${row.number ?? index + 1}. Play ${row.title}`} onclick={() => pick(row)}>
							{#if current && playing}<span class="bars" aria-hidden="true"><i></i><i></i><i></i></span>{:else}<span class="number">{row.number ?? index + 1}</span>{/if}
							<span class="glyph"><Icon name="play" size={16} /></span>
						</button>
					{:else}<span class="number">{row.number ?? index + 1}</span>{/if}
				</span>
				<span class="title-cell">
					{#if showArt}<Artwork src={row.artUrl} sizes="2.5rem" alt="" class="art" />{/if}
					<span class="text">
						{#if row.playable}<span class="title">{row.title}{#if current}<span class="nt-visually-hidden">, now playing</span>{/if}</span>
						{:else}<span class="title">{row.title}</span>{/if}
						{#if row.artist}
							<span class="artist">{#if row.credits}{#each row.credits as credit (credit.mbid + credit.join_phrase)}<a href={`/artist/${credit.mbid}`}>{credit.name}</a>{credit.join_phrase}{/each}{:else if row.artistHref}<a href={row.artistHref}>{row.artist}</a>{:else}{row.artist}{/if}{#if row.plays !== undefined}<span class="inline-plays" aria-hidden="true"> · {formatCountShort(row.plays)}</span>{/if}</span>
						{:else if row.plays !== undefined}
							<span class="artist inline-plays" aria-hidden="true">{formatCountShort(row.plays)}</span>
						{/if}
						{#if row.snippet}<span class="snippet">“{row.snippet}”</span>{/if}
						{#if hid}
							<span class="note">Hidden <button type="button" onclick={() => unhide(row)} aria-label={`Unhide ${row.title}`}>Unhide</button></span>
						{/if}
					</span>
				</span>
				{#if hasAlbum}<span class="album-cell">{#if row.album && row.albumHref}<a href={row.albumHref}>{row.album}</a>{:else}{row.album ?? ''}{/if}</span>{/if}
				{#if hasDate}<span class="date-cell">{row.addedAt === undefined ? '' : addedOn(row.addedAt)}</span>{/if}
				{#if hasPlays}<span class="plays-cell">{#if row.plays !== undefined}<span aria-hidden="true">{formatCountShort(row.plays)}</span><span class="nt-visually-hidden">{formatCount(row.plays)} plays</span>{/if}</span>{/if}
				<span class="heart-cell">
					{#if heart}
						<button type="button" class="heart" class:on={heart.liked} aria-label={`Like ${row.title}`} aria-pressed={heart.liked}
							aria-disabled={heart.pending} onclick={() => { if (!heart.pending) void heart.toggle(); }}>
							<Icon name={heart.liked ? 'heart-filled' : 'heart'} size={18} />
						</button>
					{/if}
				</span>
				<span class="duration" class:ask={!row.playable && request}>
					{#if !row.playable && request}{@render request(row)}{:else}{formatTrackDuration(row.durationMs)}{/if}
				</span>
				<span class="more-cell">
					<button type="button" class="more" data-testid="track-more" aria-haspopup="menu" aria-label={`More options for ${row.title}`}
						onclick={(event) => openMenu(row, event.currentTarget)}><Icon name="more-horizontal" size={18} /></button>
				</span>
			</li>
		{/each}
	</ol>
</div>
</div>
{#if onmove}<p class="nt-visually-hidden" role="status">{status}</p>{/if}
{#if menu}<ContextMenu request={menu} onclose={() => (menu = null)} />{/if}

<style>
	.wrap { container-type: inline-size; }
	:global(body:has(.nt-toasts)) :global(main):has(.duration.ask :global(.failure)) {
		--request-clearance: calc(var(--nt-toasts-h) + var(--nt-space-3));
		padding-block-end: var(--request-clearance);
	}
	ol, .row, .duration.ask :global(.failure), .duration.ask :global(button) { scroll-margin-block-end: var(--request-clearance, 0px); }
	.songs { --cols: 2.5rem minmax(0, 1fr) var(--pc,) 2.5rem var(--dur, 3.25rem) 2.5rem; }
	.asks { --dur: 6.5rem; }
	.duration.ask { white-space: nowrap; }
	.duration.ask:has(:global(.failure)), .duration.ask :global(.request:has(.failure)) { display: contents; }
	.duration.ask :global(.failure) { grid-area: 2 / 1 / auto / -1; max-inline-size: none; margin-block: 0 var(--nt-space-px-8); white-space: normal; }
	.head, .row { display: grid; grid-template-columns: var(--cols); align-items: center; gap: var(--nt-space-px-12); padding-inline: var(--nt-space-px-16); }
	.head { position: sticky; inset-block-start: 0; z-index: 1; min-block-size: 2.25rem; margin-block-end: var(--nt-space-px-8); border-block-end: 1px solid var(--nt-surface-tint-hover); background: var(--nt-shell-pane); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	ol { display: grid; margin: 0; padding: 0; list-style: none; }
	.group { display: flex; align-items: center; gap: var(--nt-space-px-8); min-block-size: 2.5rem; padding-inline: var(--nt-space-px-16); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); }
	.row { min-block-size: 3.5rem; border-radius: var(--nt-radius-sm); outline-offset: -2px; }
	.compact .row { min-block-size: 2.5rem; }
	.row:hover, .row:focus-within { background: var(--nt-shell-hover); }
	.row.selected { background: var(--nt-surface-tint-hover); }
	.row.highlighted { background: var(--nt-accent-tint); }
	.index { display: grid; place-items: center; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; }
	.row button.start { display: grid; place-items: center; inline-size: 100%; block-size: 2rem; min-block-size: 0; padding: 0; border: 0; border-radius: var(--nt-radius-sm); background: none; color: inherit; cursor: pointer; }
	.start > * { grid-area: 1 / 1; }
	.glyph { display: none; color: var(--nt-fg); }
	.row:hover .glyph, .start:focus-visible .glyph { display: grid; }
	.row:hover .number, .row:hover .bars, .start:focus-visible .number, .start:focus-visible .bars { visibility: hidden; }
	.current .number { color: var(--nt-accent); }
	.bars { display: flex; align-items: end; gap: 2px; block-size: 14px; }
	.bars i { inline-size: 3px; block-size: 100%; background: var(--nt-accent); animation: bar 900ms ease-in-out infinite alternate; }
	.bars i:nth-child(2) { animation-delay: -300ms; }
	.bars i:nth-child(3) { animation-delay: -600ms; }
	@keyframes bar { from { block-size: 30%; } to { block-size: 100%; } }
	.title-cell { display: flex; align-items: center; gap: var(--nt-space-px-12); min-inline-size: 0; }
	.title-cell :global(.art) { flex: none; inline-size: 2.5rem; block-size: 2.5rem; border-radius: var(--nt-radius-sm); object-fit: cover; }
	.compact .title-cell :global(.art) { display: none; }
	.text { display: grid; min-inline-size: 0; }
	.compact .text { display: flex; align-items: baseline; gap: var(--nt-space-px-8); }
	.title, .artist, .snippet, .album-cell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.title { font-size: var(--nt-text-base); line-height: var(--nt-leading-base); }
	.current .title { color: var(--nt-accent); }
	.artist, .snippet, .album-cell, .date-cell { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.snippet { font-style: italic; }
	.row a { color: inherit; text-decoration: none; }
	.row a:hover { color: var(--nt-fg); text-decoration: underline; }
	.hid :is(.title, .artist, .album-cell, .duration), .hid .title-cell :global(.art) { opacity: 0.55; }
	.note { display: flex; align-items: baseline; gap: var(--nt-space-px-8); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.row .note button { padding: 0; border: 0; background: none; color: var(--nt-fg); font: inherit; text-decoration: underline; cursor: pointer; }
	.dim .title { color: var(--nt-fg-muted); }
	.dim .title-cell :global(.art) { opacity: 0.55; }
	.counted { --pc: 5rem; }
	.album-cell, .date-cell, .inline-plays { display: none; }
	.plays-cell { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; text-align: end; }
	.duration { display: grid; justify-items: end; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; }
	.row button.heart, .row button.more { display: grid; place-items: center; inline-size: 2rem; block-size: 2rem; min-block-size: 0; padding: 0; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; opacity: 0; }
	.row:hover :is(.heart, .more), .row:focus-within :is(.heart, .more), .row button.heart.on, :is(.heart, .more):focus-visible { opacity: 1; }
	.row button.heart.on { color: var(--nt-accent); }
	.row button.heart:hover, .row button.more:hover { color: var(--nt-fg); }
	.row button.heart[aria-disabled='true'] { cursor: wait; }
	@media (pointer: coarse) { .row button.heart, .row button.more { opacity: 1; } }
	@container (min-width: 56.25rem) {
		.album { --cols: 2.5rem minmax(0, 6fr) minmax(0, 4fr) var(--pc,) 2.5rem var(--dur, 3.25rem) 2.5rem; }
		.album .album-cell { display: block; }
	}
	@container (min-width: 68.75rem) {
		.album.date { --cols: 2.5rem minmax(0, 6fr) minmax(0, 4fr) 8rem var(--pc,) 2.5rem var(--dur, 3.25rem) 2.5rem; }
		.date:not(.album) { --cols: 2.5rem minmax(0, 1fr) 8rem var(--pc,) 2.5rem var(--dur, 3.25rem) 2.5rem; }
		.date .date-cell { display: block; }
	}
	@container (width > 37.5rem) {
		.duration.ask :global(.request:has(.failure) > .ask) { justify-self: end; }
	}
	@container (max-width: 37.5rem) {
		.songs { --cols: minmax(0, 1fr) auto 2.5rem; }
		.head { display: none; }
		.row { padding-inline: var(--nt-space-px-8); }
		.reorder .row { padding-inline-start: 2rem; }
		.index, .heart-cell, .plays-cell, .duration:not(.ask) { display: none; }
		.inline-plays { display: inline; }
		.duration.ask, .duration.ask :global(.request) { display: contents; }
		.duration.ask :global(.request > :is(.ask, .state)) { grid-column: 2; }
		.more-cell { grid-area: 1 / 3; }
		.row button.more { opacity: 1; }
	}
	.reorder .head, .reorder .row { padding-inline-start: 2rem; }
	.row { position: relative; }
	.row button.grip { position: absolute; inset-block: 0; inset-inline-start: var(--nt-space-px-6); display: grid; place-items: center; inline-size: 1.5rem; min-block-size: 0; padding: 0; border: 0; background: none; color: var(--nt-fg-muted); cursor: grab; opacity: 0; touch-action: none; user-select: none; -webkit-user-select: none; }
	.row:hover .grip, .row:focus-within .grip, .grip:focus-visible { opacity: 1; }
	.row.dragging { opacity: 0.55; }
	.row.drop-before { box-shadow: 0 -2px 0 var(--nt-accent); }
	.row.drop-after { box-shadow: 0 2px 0 var(--nt-accent); }
	:global(html[data-row-dragging]), :global(html[data-row-dragging] *) { cursor: grabbing !important; user-select: none; }
	@media (pointer: coarse) { .row button.grip { opacity: 1; } }
	@media (forced-colors: active) { .row.drop-before { box-shadow: 0 -2px 0 Highlight; } .row.drop-after { box-shadow: 0 2px 0 Highlight; } }
	@media (prefers-reduced-motion: reduce) { .bars i { animation: none; } }
</style>
