<script lang="ts">
	import { untrack } from 'svelte';
	import { latest } from '../latest.js';
	import { listener } from '../listener/index.svelte.js';
	import { hidden, type Saved } from './hidden.svelte.js';

	let failed = $state<Saved>();
	let settled = $state(false);
	$effect(() => {
		const revision = listener.revision;
		settled = false;
		failed = undefined;
		void untrack(() => hidden.load()).then(() => { if (listener.revision === revision) settled = true; });
	});

	const claim = latest();
	async function unhide(run: Promise<Saved>) {
		const isLatest = claim();
		const done = await run;
		if (isLatest()) failed = done;
	}
</script>

<section aria-labelledby="settings-hidden-heading">
	<h2 class="nt-workbench-heading" id="settings-hidden-heading">Hidden songs and artists</h2>
	<p class="hint">Hidden songs and artists are skipped when you play. Only you can see this list.</p>
	{#if settled && !hidden.loaded}
		<p role="alert">We couldn’t load this list. Reload the page to try again.</p>
	{:else if hidden.tracks.length === 0 && hidden.artists.length === 0}
		{#if hidden.loaded}<p>Nothing hidden</p>{/if}
	{:else}
		{#if hidden.artists.length}
			<h3>Artists</h3>
			<ul class="nt-signed-list" role="list">
				{#each hidden.artists as artist (artist.id)}
					<li><span class="name">{artist.name}</span>
						<button type="button" aria-label={`Unhide ${artist.name}`} onclick={() => unhide(hidden.unhideArtist(artist.id))}>Unhide</button></li>
				{/each}
			</ul>
		{/if}
		{#if hidden.tracks.length}
			<h3>Songs</h3>
			<ul class="nt-signed-list" role="list">
				{#each hidden.tracks as track (track.id)}
					<li><span class="name">{track.title}{#if track.artist}<span class="by"> · {track.artist}</span>{/if}</span>
						<button type="button" aria-label={`Unhide ${track.title}`} onclick={() => unhide(hidden.unhideTrack(track.id))}>Unhide</button></li>
				{/each}
			</ul>
		{/if}
	{/if}
	{#if failed === false || failed === 'reload'}<p role="alert">We couldn’t save that change. {failed ? 'Reload this page and try' : 'Try'} again.</p>{/if}
</section>

<style>
	.hint, .by { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	li { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-16); }
	.name { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	li button { flex: none; }
</style>
