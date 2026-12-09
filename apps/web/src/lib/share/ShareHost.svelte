<script lang="ts">
	import { shareDialogStore } from './shareDialogStore.svelte.js';
</script>

{#if shareDialogStore.current}
	{@const { target, currentSeconds } = shareDialogStore.current}
	{#await import('./ShareDialog.svelte') then { default: ShareDialog }}
		<ShareDialog {target} origin={window.location.origin} {currentSeconds} onclose={shareDialogStore.close} />
	{/await}
{/if}
