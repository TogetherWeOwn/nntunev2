<script lang="ts">
	import '#lib/design/signed-in.css';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { observeAccountSession, type AccountSession } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { playAll, playId, playTracks, shuffled } from '#lib/catalogue/play.js';
	import { libraryItemRow, libraryItemTrack, unknownPlayRow } from '#lib/catalogue/track-rows.js';
	import CollectionHeader from '#lib/ui/CollectionHeader.svelte';
	import ActionRow from '#lib/ui/ActionRow.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import { songRadio } from '#lib/catalogue/radio-actions.js';
	import TrackTable from '#lib/ui/TrackTable.svelte';
	import { rowsSummary } from '#lib/ui/track-table.js';
	import Icon from '#lib/design/Icon.svelte';
	import { LIBRARY_AUTH_TRANSITION_KEY, type LibraryItem } from '#lib/library/cache.js';
	import { loadRecentPlays, recentPlayItems, type RecentPlay } from '#lib/library/recent-plays.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';

	type View =
		| { kind: 'loading' | 'sign-in' | 'error' | 'unsupported' }
		| { kind: 'ready'; plays: RecentPlay[]; items: Map<string, LibraryItem>; session: AccountSession };

	const player = getAppPlayer();
	let view = $state.raw<View>({ kind: 'loading' });
	let active: AbortController | undefined;
	const account = observeAccountSession(() => {
		active?.abort();
		view = { kind: 'error' };
	});

	async function load(): Promise<void> {
		account.prepare();
		active?.abort();
		const request = new AbortController();
		active = request;
		view = { kind: 'loading' };
		const { signal } = request;
		const owner = await account.capture();
		if (signal.aborted) return;
		if (!owner?.isCurrent()) {
			view = { kind: navigator.locks ? 'error' : 'unsupported' };
			return;
		}
		const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal, session: { owner } });
		const publish = (next: View) => owner.run(() => {
			if (signal.aborted) return;
			view = next;
			return true;
		});
		try {
			const sent = await owner.run(() => signal.aborted ? undefined : {
				plays: loadRecentPlays(client)
			});
			if (!sent) throw new Error('Could not verify listening history session');
			const plays = await sent.plays;
			let items = new Map<string, LibraryItem>();
			if (plays.length > 0) {
				try {
					const listed = await owner.run(() => signal.aborted ? undefined : {
						items: client.get<unknown>('/v1/library')
					});
					if (listed) items = recentPlayItems(await listed.items);
				} catch (error) {
					if (error instanceof ApiError && error.status === 401) throw error;
				}
			}
			if (!await publish({ kind: 'ready', plays, items, session: owner }) && !signal.aborted) view = { kind: 'error' };
		} catch (error) {
			const signedOut = error instanceof ApiError && error.status === 401;
			if (!await publish({ kind: signedOut ? 'sign-in' : 'error' }) && !signal.aborted) view = { kind: 'error' };
		}
	}

	$effect(() => {
		function reset(): void {
			active?.abort();
			view = { kind: 'sign-in' };
		}
		function onStorage(event: StorageEvent): void {
			if (event.key === LIBRARY_AUTH_TRANSITION_KEY) reset();
		}
		const unsubscribe = subscribeLocalAuthTransition(reset);
		window.addEventListener('storage', onStorage);
		void load();
		return () => {
			account.dispose();
			active?.abort();
			unsubscribe();
			window.removeEventListener('storage', onStorage);
		};
	});

	const entries = $derived.by(() => {
		if (view.kind !== 'ready') return [];
		const { plays, items } = view;
		return plays.map((play) => ({ play, item: items.get(play.trackId) }));
	});
	const rows = $derived(entries.map(({ play, item }) => (item ? libraryItemRow(item, play) : unknownPlayRow(play))));
	const tracks = $derived([...new Map(entries.flatMap(({ item }) => (item ? [libraryItemTrack(item)] : [])).map((track) => [playId(track), track])).values()]);
	const playingId = $derived(player.selection.track?.id ?? null);

	/** Another tab can change the account while this page stays open. The press then plays nothing and loads the new listener's history. */
	function act(run: (session: AccountSession) => unknown): void {
		if (view.kind !== 'ready') return;
		void (view.session.isCurrent() ? run(view.session) : load());
	}
</script>

<svelte:head>
	<title>Recently played — NNTune</title>
</svelte:head>

{#snippet cover()}<div style="display:grid;place-items:center;background:linear-gradient(135deg, var(--nt-accent), color-mix(in srgb, var(--nt-accent) 35%, var(--nt-shell-pane)));color:var(--nt-accent-fg)"><Icon name="clock" size={96} /></div>{/snippet}
{#snippet meta()}<span>{rowsSummary(rows)}</span>{/snippet}

<main class="nt-workbench-page nt-signed-page" id="main-content" style="display:grid;align-content:start;gap:var(--nt-space-px-24)">
	{#if view.kind === 'ready' && rows.length > 0}
		<CollectionHeader eyebrow="History" title="Recently played" {cover} {meta} />
		<ActionRow canPlay={tracks.length > 0} onplay={() => act((session) => playAll(player, tracks, undefined, session))} onshuffle={() => act((session) => playAll(player, shuffled(tracks), undefined, session))} />
		<TrackTable onradio={(row) => act((session) => songRadio(player, session)(row))} {rows} label="Recently played" dateLabel="Played" {playingId} playing={player.transportStatus === 'playing'} onplay={(row) => act((session) => playTracks(player, tracks, tracks.find((track) => playId(track) === row.id), undefined, session))} />
	{:else}
		<h1 class="nt-workbench-title">Recently played</h1>
		{#if view.kind === 'loading'}
			<p role="status">Loading listening history…</p>
		{:else if view.kind === 'sign-in'}
			<p><a href="/login">Sign in</a> to see your listening history.</p>
		{:else if view.kind === 'unsupported'}
			<p role="status">Listening history requires a browser with Web Locks support.</p>
		{:else if view.kind === 'error'}
			<p role="alert">Could not load your listening history.</p>
			<button type="button" onclick={load}>Retry</button>
		{:else}
			<EmptyState icon="clock" title="Songs you play will appear here" hint="Start listening to build your history." action={{ label: 'Find songs', href: '/search' }} />
		{/if}
	{/if}
</main>
