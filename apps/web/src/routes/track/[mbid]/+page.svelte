<script lang="ts">
	import { page } from '$app/state';
	import TrackView from '#lib/catalogue/TrackView.svelte';
</script>

<TrackView mbid={page.params.mbid ?? ''} />
