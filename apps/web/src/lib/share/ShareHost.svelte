<script lang="ts">
	import ShareDialog from './ShareDialog.svelte';
	import { shareDialogStore } from './shareDialogStore.svelte.js';
</script>

{#if shareDialogStore.current}
	{@const { target, currentSeconds } = shareDialogStore.current}
	<ShareDialog {target} origin={window.location.origin} {currentSeconds} onclose={shareDialogStore.close} />
{/if}
