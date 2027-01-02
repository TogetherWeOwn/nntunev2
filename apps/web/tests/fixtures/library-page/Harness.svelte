<script lang="ts">
	import PlaylistDialogs from '../../../src/lib/library/PlaylistDialogs.svelte';
	import Library from '../../../src/routes/library/(saved)/+page.svelte';
</script>

<Library data={{ unresolvedAlbum: false }} />
<PlaylistDialogs />
