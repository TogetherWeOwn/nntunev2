<script lang="ts">
	import PlaylistDialogs from '../../../src/lib/library/PlaylistDialogs.svelte';
	import PlaylistView from '../../../src/lib/library/PlaylistView.svelte';
	import { setAppPlayer } from '../../../src/lib/player/appPlayerContext.js';
	import ToastHost from '../../../src/lib/shell/ToastHost.svelte';
	import { onToasts, type Toast } from '../../../src/lib/shell/toasts.js';

	const params = new URLSearchParams(location.search);
	const snapshot = { tracks: [], currentIndex: -1 };
	setAppPlayer({ queue: { subscribe: (run: (value: typeof snapshot) => void) => (run(snapshot), () => {}) }, transportStatus: 'paused', media: {} } as never);
	let toasts = $state<Toast[]>([]);
	$effect(() => onToasts((next) => (toasts = [...next])));
</script>

<div class="shell"><PlaylistView id={params.get('id') ?? ''} /></div>
<PlaylistDialogs />
<ToastHost {toasts} />

<style>
	.shell { box-sizing: border-box; max-inline-size: 70rem; margin-inline: auto; padding-inline: var(--nt-workbench-gutter, 1.5rem); background: var(--nt-shell-pane); }
</style>
