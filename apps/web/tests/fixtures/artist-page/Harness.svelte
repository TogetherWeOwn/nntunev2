<script lang="ts">
	import AppPlayer from '../../../src/lib/player/AppPlayer.svelte';
	import Artist from '../../../src/routes/artist/[mbid]/+page.svelte';
	import Discography from '../../../src/routes/artist/[mbid]/discography/+page.svelte';

	const discography = new URLSearchParams(window.location.search).has('discography');
</script>

<AppPlayer>{#if discography}<Discography />{:else}<Artist />{/if}</AppPlayer>
