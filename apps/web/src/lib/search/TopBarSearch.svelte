<script lang="ts">
	import { goto } from '$app/navigation';
	import Icon from '#lib/design/Icon.svelte';
	import SearchBox from './SearchBox.svelte';

	// Enter opens the Search page; typing only asks for suggestions. Styled by the shell layout.
	let { browseCurrent = false }: { browseCurrent?: boolean } = $props();
	let text = $state('');
</script>

<form class="nt-topbar-search" role="search" aria-label="Top bar" onsubmit={(event) => {
	event.preventDefault();
	const query = text.trim();
	text = '';
	void goto(query ? `/search?q=${encodeURIComponent(query)}` : '/search');
}}>
	<Icon name="search" size={20} />
	<SearchBox bind:value={text} label="Search" placeholder="Search artists, albums and tracks" onpick={() => (text = '')} />
	<a class="nt-browse" href="/search" aria-label="Browse" title="Browse" aria-current={browseCurrent ? 'page' : undefined}>
		<Icon name="folder" size={20} />
	</a>
</form>
