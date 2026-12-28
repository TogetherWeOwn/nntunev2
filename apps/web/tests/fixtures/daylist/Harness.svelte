<script lang="ts">
	import AppPlayer from '../../../src/lib/player/AppPlayer.svelte';
	import ToastHost from '../../../src/lib/shell/ToastHost.svelte';
	import { onToasts, type Toast } from '../../../src/lib/shell/toasts.js';
	import Daylist from '../../../src/routes/daylist/+page.svelte';

	let toasts = $state<Toast[]>([]);
	$effect(() => onToasts((next) => (toasts = [...next])));
</script>

<AppPlayer><Daylist /></AppPlayer>
<ToastHost {toasts} />
