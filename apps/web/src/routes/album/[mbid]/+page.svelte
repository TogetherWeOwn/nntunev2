<script lang="ts">
	import { page } from '$app/state';
	import AlbumView from '#lib/catalogue/AlbumView.svelte';
</script>

<AlbumView mbid={page.params.mbid ?? ''} />
