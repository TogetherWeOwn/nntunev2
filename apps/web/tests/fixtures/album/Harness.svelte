<script lang="ts">
	import AlbumView from '../../../src/lib/catalogue/AlbumView.svelte';
	import { setAppPlayer } from '../../../src/lib/player/appPlayerContext.js';
	import ShareHost from '../../../src/lib/share/ShareHost.svelte';

	const params = new URLSearchParams(location.search);
	const playing = params.get('playing');
	const state = { tracks: playing ? [{ id: playing, title: '', artist: '', streamUrl: '' }] : [], currentIndex: playing ? 0 : -1 };
	setAppPlayer({
		queue: { subscribe: (run: (value: typeof state) => void) => (run(state), () => {}) },
		transportStatus: playing ? 'playing' : 'paused',
		media: { pauseCurrent: () => Object.assign(window, { __paused: true }), playCurrent: () => undefined }
	} as never);
</script>

<AlbumView mbid={params.get('mbid') ?? ''} />
<ShareHost />
