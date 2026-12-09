<script lang="ts">
	/**
	 * Settings control for private listening. Browser playback binds to the account only once a
	 * verified library read has run, so this mounts that read itself.
	 */
	import { onMount } from 'svelte';
	import { createLibraryListing } from '../library/listing.svelte.js';
	import { getAppPlayer } from './appPlayerContext.js';

	const player = getAppPlayer();
	const listing = createLibraryListing(player);
	onMount(() => listing.start());
	const state = $derived(player.privateListening);
</script>

<section aria-labelledby="settings-listening-heading">
	<h2 class="nt-workbench-heading" id="settings-listening-heading">Listening</h2>
	<p>Private listening keeps what you play out of your listening history.</p>
	<button class="nt-button nt-button--ghost" type="button" disabled={!state} aria-pressed={state?.enabled} aria-disabled={state?.pending}
		onclick={() => { if (state && !state.pending) void player.setPrivateListening(!state.enabled); }}>Private listening</button>
	<p aria-live="polite" class:nt-visually-hidden={!state?.feedback}>{state?.feedback ?? ''}</p>
</section>
