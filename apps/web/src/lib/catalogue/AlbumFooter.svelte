<script lang="ts">
	/** Under an album's tracks: release date, country, label with catalogue number, and the ℗ line. Shows nothing until the mirror has facts for the release. */
	import { onDestroy, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '../api/client.js';
	import { observeAccountSession } from '../auth-fence.js';
	import { readReleaseInfo } from './client.js';
	import { releaseFacts, type ReleaseFacts } from './credit-text.js';

	let { mbid }: { mbid: string } = $props();
	let facts = $state.raw<ReleaseFacts | null>(null);
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); facts = null; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	$effect(() => {
		const id = mbid;
		untrack(() => void load(id));
	});

	async function load(id: string) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		facts = null;
		try {
			const owner = await account.capture();
			if (!owner) return;
			const info = await readReleaseInfo(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), id, signal);
			if (!signal.aborted) facts = releaseFacts(info);
		} catch {
			// A footer is an extra: when it does not load the album page reads as before.
		}
	}
</script>

{#if facts}
	<footer class="footer" aria-label="Release details">
		{#if facts.date}<p class="date">{facts.date}</p>{/if}
		{#if facts.country}<p>Released in {facts.country}</p>{/if}
		{#each facts.labels as label (label.name + label.catalogueNumber)}
			<p>{label.name}{#if label.catalogueNumber}<span class="catno">Cat. no. {label.catalogueNumber}</span>{/if}</p>
		{/each}
		{#if facts.phonographic}<p>{facts.phonographic}</p>{/if}
	</footer>
{/if}

<style>
	.footer { display: grid; gap: var(--nt-space-px-4); padding-block: var(--nt-space-px-24); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	p { margin: 0; }
	.date { color: var(--nt-fg); }
	.catno::before { content: ' · '; }
</style>
