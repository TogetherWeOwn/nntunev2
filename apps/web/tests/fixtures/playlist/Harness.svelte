<script lang="ts">
	import CreatePlaylistDialog, { openCreatePlaylist } from '../../../src/lib/library/CreatePlaylistDialog.svelte';
	import PlaylistView from '../../../src/lib/library/PlaylistView.svelte';
	import { setAppPlayer } from '../../../src/lib/player/appPlayerContext.js';

	const params = new URLSearchParams(location.search);
	const state = { tracks: [], currentIndex: -1 };
	setAppPlayer({ queue: { subscribe: (run: (value: typeof state) => void) => (run(state), () => {}) }, transportStatus: 'paused', media: {} } as never);
</script>

<button type="button" class="harness" onclick={openCreatePlaylist}>Create playlist</button>
<CreatePlaylistDialog />
<PlaylistView id={params.get('id') ?? ''} />

<style>
	.harness { position: fixed; z-index: 10; inset: 0 auto auto 0; opacity: 0; }
</style>
