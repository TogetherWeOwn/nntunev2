<script lang="ts">
	import type { PickedId } from '#lib/catalogue/ids.js';
	import '#lib/design/signed-in.css';
	import { untrack } from 'svelte';
	import { ApiError } from '#lib/api/client.js';
	import { playAll, playId, playTracks, shuffled } from '#lib/catalogue/play.js';
	import { songRadio } from '#lib/catalogue/radio-actions.js';
	import { libraryItemRow, libraryItemTrack, unknownPlayRow } from '#lib/catalogue/track-rows.js';
	import CollectionHeader from '#lib/ui/CollectionHeader.svelte';
	import ActionRow from '#lib/ui/ActionRow.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import TrackTable from '#lib/ui/TrackTable.svelte';
	import { rowsSummary } from '#lib/ui/track-table.js';
	import Icon from '#lib/design/Icon.svelte';
	import type { LibraryItem } from '#lib/library/cache.js';
	import { loadRecentPlays, recentPlayItems, unlistedPlayItems, type RecentPlay } from '#lib/library/recent-plays.js';
	import { listener, type ListenerOwner, type Owned } from '#lib/listener/index.svelte.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';

	type View =
		| { kind: 'loading' | 'signin' | 'error' | 'unsupported' }
		| { kind: 'ready'; owner: ListenerOwner; plays: RecentPlay[]; items: Map<string, Owned<LibraryItem>> };

	const player = getAppPlayer();
	let view = $state.raw<View>({ kind: 'loading' });
	let abort: AbortController | undefined;
	let activeOwner: ListenerOwner | undefined;

	async function load(): Promise<void> {
		abort?.abort();
		activeOwner = undefined;
		const { signal } = (abort = new AbortController());
		if (typeof navigator !== 'undefined' && !navigator.locks) {
			view = { kind: 'unsupported' };
			return;
		}
		view = { kind: 'loading' };
		let owner: ListenerOwner | undefined;
		try {
			owner = await listener.acquire(signal);
			if (signal.aborted) return;
			if (!owner) {
				view = { kind: 'error' };
				return;
			}
			activeOwner = owner;
			const sent = await owner.session.run(() => (signal.aborted ? undefined : {
				plays: loadRecentPlays(owner!.api, signal)
			}));
			if (!sent) {
				if (!signal.aborted) view = { kind: 'error' };
				return;
			}
			const plays = await sent.plays;
			let items = new Map<string, Owned<LibraryItem>>();
			if (plays.length > 0) {
				try {
					const listed = await owner.session.run(() => (signal.aborted ? undefined : {
						items: owner!.api.get<unknown>('/v1/library', undefined, signal)
					}));
					if (listed) {
						items = new Map([...recentPlayItems(await listed.items)].map(([id, item]) => [id, owner!.own(item)]));
					}
				} catch (error) {
					if (error instanceof ApiError && error.status === 401) throw error;
				}
			}
			const verified = await owner.session.run(() => !signal.aborted);
			if (signal.aborted) return;
			if (!owner.ensureCurrent()) return;
			view = verified ? { kind: 'ready', owner, plays, items } : { kind: 'error' };
			if (!verified) return;
			const unlisted = await unlistedPlayItems(owner, plays, items, signal);
			if (!unlisted.size || signal.aborted || !owner.ensureCurrent()) return;
			view = { kind: 'ready', owner, plays, items: new Map([...items, ...unlisted]) };
		} catch (error) {
			if (signal.aborted) return;
			const signedOut = error instanceof ApiError && error.status === 401;
			if (owner && !owner.ensureCurrent()) return;
			view = { kind: signedOut ? 'signin' : 'error' };
		}
	}

	$effect(() => {
		const off = listener.onSwitch((reason, retired) => {
			if (reason === 'expired') {
				if (retired && retired === activeOwner) void load();
				return;
			}
			if (reason === 'transition' || reason === 'local') {
				abort?.abort();
				activeOwner = undefined;
				view = { kind: 'signin' };
			} else if (reason === 'fence') {
				abort?.abort();
				activeOwner = undefined;
				view = { kind: 'error' };
			} else {
				void load();
			}
		});
		const offStale = listener.onStalePress((stale) => {
			if (stale === activeOwner && listener.current !== stale) void load();
		});
		untrack(() => void load());
		return () => {
			off();
			offStale();
			abort?.abort();
		};
	});

	const entries = $derived.by(() => {
		if (view.kind !== 'ready') return [];
		const { owner, plays, items } = view;
		return plays.map((play) => ({ owner, play, item: items.get(play.trackId) }));
	});
	const rows = $derived(entries.map(({ owner, play, item }) => (item ? libraryItemRow(item, play) : unknownPlayRow(play, owner))));
	const tracks = $derived([...new Map(entries.flatMap(({ item }) => (item ? [libraryItemTrack(item)] : [])).map((track) => [playId(track), track])).values()]);
	const playingId = $derived(player.selection.track?.id ?? null);
	const playFrom = (id: PickedId) => void playTracks(player, tracks, tracks.find((track) => playId(track) === id), id);
</script>

<svelte:head>
	<title>Recently played — NNTune</title>
</svelte:head>

{#snippet cover()}<div style="display:grid;place-items:center;background:linear-gradient(135deg, var(--nt-accent), color-mix(in srgb, var(--nt-accent) 35%, var(--nt-shell-pane)));color:var(--nt-accent-fg)"><Icon name="clock" size={96} /></div>{/snippet}
{#snippet meta()}<span>{rowsSummary(rows)}</span>{/snippet}

<main class="nt-workbench-page nt-signed-page" id="main-content" aria-busy={view.kind === 'loading'} style="display:grid;align-content:start;gap:var(--nt-space-px-24)">
	{#if view.kind === 'ready' && rows.length > 0}
		<CollectionHeader eyebrow="History" title="Recently played" {cover} {meta} />
		<ActionRow canPlay={tracks.length > 0} onplay={() => void playAll(player, tracks)} onshuffle={() => void playAll(player, shuffled(tracks))} />
		<TrackTable onradio={songRadio(player)} {rows} label="Recently played" dateLabel="Played" {playingId} playing={player.transportStatus === 'playing'} onplay={(row) => playFrom(row.id)} />
	{:else}
		<h1 class="nt-workbench-title">Recently played</h1>
		{#if view.kind === 'loading'}
			<p role="status">Loading listening history…</p>
		{:else if view.kind === 'signin'}
			<p><a href="/login">Sign in</a> to see your listening history.</p>
		{:else if view.kind === 'unsupported'}
			<p role="status">Listening history requires a browser with Web Locks support.</p>
		{:else if view.kind === 'error'}
			<p role="alert">Could not load your listening history.</p>
			<button type="button" onclick={() => void load()}>Retry</button>
		{:else}
			<EmptyState icon="clock" title="Songs you play will appear here" hint="Start listening to build your history." action={{ label: 'Find songs', href: '/search' }} />
		{/if}
	{/if}
</main>
