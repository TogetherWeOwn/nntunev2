<script lang="ts">
	import { onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '#lib/api/client.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { readDaylist, type Daylist } from '#lib/catalogue/daylist.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { artAt } from '#lib/library/art.js';

	// An extra shelf: no history, signed out or a failed read all hide it.
	let daylist = $state.raw<Daylist | null>(null);
	let attempt = $state(0);

	$effect(() => {
		void attempt;
		const abort = new AbortController();
		readDaylist(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }), -new Date().getTimezoneOffset(), abort.signal).then(
			(loaded) => { if (!abort.signal.aborted) daylist = loaded.tracks.length ? loaded : null; },
			() => { if (!abort.signal.aborted) daylist = null; }
		);
		return () => abort.abort();
	});

	onMount(() => subscribeLocalAuthTransition(() => { daylist = null; attempt++; }));
</script>

{#if daylist}
	<Shelf title="Your Daylist">
		<MediaCard title={daylist.title} lines={daylist.subtitle ? [daylist.subtitle] : []} art={artAt(daylist.tracks[0]?.art_url ?? null, 250)} href="/daylist" />
	</Shelf>
{/if}
