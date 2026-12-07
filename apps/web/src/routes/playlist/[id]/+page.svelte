<script lang="ts">
	import { page } from '$app/state';
	import PlaylistView from '#lib/library/PlaylistView.svelte';
</script>

<PlaylistView id={page.params.id ?? ''} />
