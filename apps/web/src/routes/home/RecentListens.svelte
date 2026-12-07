<script lang="ts">
	import { onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { LIBRARY_AUTH_TRANSITION_KEY, type LibraryItem } from '#lib/library/cache.js';
	import HomeTrackRow from './HomeTrackRow.svelte';
	import { createRecentListensReader, type RecentListensView } from './recent-listens.js';

	let { items, trackHref }: { items: readonly LibraryItem[]; trackHref: (item: LibraryItem) => string } = $props();
	const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
	const eventLabel = { start: 'Playback started', complete: 'Playback completed', skip: 'Playback skipped' };
	let view = $state<RecentListensView>({ kind: 'loading' });
	const account = observeAccountSession(() => reader.invalidate());
	const reader = createRecentListensReader(PUBLIC_API_BASE_URL, (next) => (view = next), account.capture);
	const load = () => {
		account.prepare();
		return reader.load();
	};

	onMount(() => {
		const unsubscribe = subscribeLocalAuthTransition(reader.invalidate);
		void load();
		return () => {
			account.dispose();
			unsubscribe();
			reader.cancel();
		};
	});
</script>

<svelte:window
	onpagehide={reader.invalidate}
	onfocus={reader.checkCurrent}
	onstorage={({ key }) => { if (key === LIBRARY_AUTH_TRANSITION_KEY) reader.invalidate(); }}
/>
<svelte:document onvisibilitychange={reader.checkCurrent} />

<section aria-labelledby="home-listens-heading">
	<h2 class="nt-workbench-heading" id="home-listens-heading">Recent listens</h2>
	{#if view.kind === 'loading'}
		<p role="status">Loading listening history…</p>
	{:else if view.kind === 'empty'}
		<p>No listening events have been recorded for this account.</p>
	{:else if view.kind === 'sign-in'}
		<p><a href="/login">Sign in</a> to see your listening history.</p>
	{:else if view.kind === 'refused'}
		<p role="alert">You do not have access to this listening history.</p>
	{:else if view.kind === 'error' || view.kind === 'stale'}
		<p role="status">
			{view.kind === 'stale'
				? 'Listening history is hidden until you check the current session again.'
				: 'Could not load listening history.'}
		</p>
		<button type="button" onclick={load}>Retry loading listening history</button>
	{:else if view.kind === 'ready'}
		<ul class="home-track-list" role="list">
			{#each view.events as event (event.key)}
				{@const item = items.find(({ id }) => id === event.track)}
				<li>
					{#if item}<HomeTrackRow {item} href={trackHref(item)} />{/if}
					<div class="event">
						<span>{eventLabel[event.event]}{#if !item}{' · Track reference: '}<bdi>{event.track}</bdi>{/if}</span>
						<time datetime={event.recordedAt.toISOString()}>{dateFormat.format(event.recordedAt)}</time>
					</div>
				</li>
			{/each}
		</ul>
	{/if}
</section>

<style>
	h2 { margin-block: 0 .7rem; }
	.event {
		display: flex;
		flex-wrap: wrap;
		justify-content: space-between;
		gap: .25rem .55rem;
		padding: .2rem .62rem .38rem;
		overflow-wrap: anywhere;
		color: var(--nt-fg-muted);
		font-size: .72rem;
	}
</style>
