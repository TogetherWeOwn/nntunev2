<script lang="ts">
	import { beforeNavigate } from '$app/navigation';
	import Icon from '#lib/design/Icon.svelte';
	import { cancelPending, clearBox, focusMain, focusSearchBox, SEARCH_BOX_ID, searchBox, submit, syncFromUrl, typed } from './live.svelte.js';

	// The one search box: typing updates the URL and the results page live, with no dropdown. Styled by the shell layout.
	let { browseCurrent = false }: { browseCurrent?: boolean } = $props();
	$effect(syncFromUrl);
	beforeNavigate(cancelPending);

	function keydown(event: KeyboardEvent) {
		if (event.key !== 'Escape' || event.isComposing) return;
		// Chrome's own Escape would clear the box and fire an input that navigates.
		event.preventDefault();
		if (searchBox.text) clearBox();
		else focusMain();
	}
</script>

<form class="nt-topbar-search" role="search" aria-label="Top bar" onsubmit={(event) => { event.preventDefault(); submit(); }}>
	<Icon name="search" size={20} />
	<input id={SEARCH_BOX_ID} type="search" name="q" aria-label="Search" placeholder="Search artists, albums and tracks" maxlength={100}
		autocomplete="off" spellcheck="false" bind:value={searchBox.text} oninput={typed} onkeydown={keydown} />
	{#if searchBox.text}
		<button type="button" class="nt-clear" aria-label="Clear search" title="Clear search"
			onpointerdown={(event) => event.preventDefault()} onclick={() => { clearBox(); focusSearchBox(); }}>
			<Icon name="x" size={18} />
		</button>
	{/if}
	<a class="nt-browse" href="/search" aria-label="Browse" title="Browse" aria-current={browseCurrent ? 'page' : undefined}>
		<Icon name="folder" size={20} />
	</a>
</form>

<style>
	input::-webkit-search-cancel-button { appearance: none; }
	.nt-clear { display: grid; flex: none; place-items: center; inline-size: 2rem; block-size: 2rem; padding: 0; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; }
	.nt-clear:hover { color: var(--nt-fg); }
</style>
