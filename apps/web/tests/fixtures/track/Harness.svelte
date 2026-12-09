<script lang="ts">
	import TrackView from '../../../src/lib/catalogue/TrackView.svelte';
	import { setAppPlayer } from '../../../src/lib/player/appPlayerContext.js';

	const params = new URLSearchParams(location.search);
	const playing = params.get('playing');
	const state = { tracks: playing ? [{ id: playing, title: '', artist: '', streamUrl: '' }] : [], currentIndex: playing ? 0 : -1 };
	setAppPlayer({
		queue: { subscribe: (run: (value: typeof state) => void) => (run(state), () => {}) },
		transportStatus: playing ? 'playing' : 'paused',
		media: { pauseCurrent: () => Object.assign(window, { __paused: true }), playCurrent: () => undefined }
	} as never);
</script>

<TrackView mbid={params.get('mbid') ?? ''} />
