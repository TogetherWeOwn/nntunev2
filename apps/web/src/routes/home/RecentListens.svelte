<script lang="ts">
	import { onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { LIBRARY_AUTH_TRANSITION_KEY, type LibraryItem } from '#lib/library/cache.js';
	import { displayTitle } from '#lib/library/order.js';
	import { createRecentListensReader, type RecentListensView } from './recent-listens.js';

	let { items }: { items: readonly LibraryItem[] } = $props();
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
	<h2 id="home-listens-heading">Recent listens</h2>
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
		<ul role="list">
			{#each view.events as event (event.key)}
				{@const item = items.find(({ id }) => id === event.track)}
				<li>
					{#if item}<strong>{displayTitle(item)}</strong>{/if}
					<span>
						{eventLabel[event.event]}{#if !item}{' · Track reference: '}<bdi>{event.track}</bdi>{/if}
					</span>
					<time datetime={event.recordedAt.toISOString()}>{dateFormat.format(event.recordedAt)}</time>
				</li>
			{/each}
		</ul>
	{/if}
</section>

<style>
	h2 { font-size: 1.2rem; margin-block: var(--nt-space-4) var(--nt-space-2); }
	ul { list-style: none; margin: 0; padding: 0; }
	li {
		display: grid;
		gap: var(--nt-space-1);
		padding: var(--nt-space-2);
		border-block-end: 1px solid var(--nt-border);
		background: var(--nt-bg-raised);
		overflow-wrap: anywhere;
	}
	time { color: var(--nt-fg-muted); font-size: .85rem; }
</style>
